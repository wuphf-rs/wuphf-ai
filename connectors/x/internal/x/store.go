package xconnector

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"time"

	_ "github.com/mattn/go-sqlite3"
)

// Store is the connector's session file (x.session.db): the X cookies, the
// account's XChat keys, the conversation keys and tokens twittermeow learns,
// and the catch-up checkpoints. It is the connector's state, never the
// core's: routing, mapping and dedup stay in the core.
type Store struct {
	db *sql.DB
}

// migrations are the schema's steps, in order; migration i+1 brings the
// schema from version i to version i+1. Append only: a released step never
// changes.
var migrations = []string{
	// 1: cookies, the account and its keys, conversation keys and tokens.
	`CREATE TABLE cookies (
		name  TEXT PRIMARY KEY,
		value TEXT NOT NULL
	);
	CREATE TABLE account (
		key   TEXT PRIMARY KEY,
		value TEXT NOT NULL
	);
	CREATE TABLE conversation_keys (
		conversation_id TEXT NOT NULL,
		key_version     TEXT NOT NULL,
		key             BLOB NOT NULL,
		created_at      INTEGER NOT NULL,
		expires_at      INTEGER,
		PRIMARY KEY (conversation_id, key_version)
	);
	CREATE TABLE conversation_keys_not_for_us (
		conversation_id     TEXT NOT NULL,
		key_version         TEXT NOT NULL,
		signing_key_version TEXT NOT NULL,
		PRIMARY KEY (conversation_id, key_version)
	);
	CREATE TABLE conversation_tokens (
		conversation_id TEXT PRIMARY KEY,
		token           TEXT NOT NULL
	);`,
	// 2: the owner's own reaction per message, since X removes a reaction by
	// its emoji and a cleared reaction arrives without one.
	`CREATE TABLE own_reactions (
		conversation_id TEXT NOT NULL,
		sequence_id     TEXT NOT NULL,
		emoji           TEXT NOT NULL,
		PRIMARY KEY (conversation_id, sequence_id)
	);`,
	// 3: catch-up: the newest XChat sequence id bridged, account-wide.
	`CREATE TABLE checkpoints (
		key   TEXT PRIMARY KEY,
		value TEXT NOT NULL
	);`,
}

// OpenStore opens (creating it when missing) the session file at path and
// brings its schema up to date.
func OpenStore(path string) (*Store, error) {
	db, err := sql.Open("sqlite3", "file:"+path+"?_busy_timeout=5000&_journal_mode=WAL&_foreign_keys=on")
	if err != nil {
		return nil, fmt.Errorf("open the X session %s: %w", path, err)
	}
	// One writer: SQLite serialises writes anyway, and one connection keeps
	// the busy handling out of the picture.
	db.SetMaxOpenConns(1)
	store := &Store{db: db}
	if err := store.migrate(context.Background()); err != nil {
		db.Close()
		return nil, fmt.Errorf("migrate the X session %s: %w", path, err)
	}
	return store, nil
}

// Close closes the session file.
func (s *Store) Close() error { return s.db.Close() }

func (s *Store) migrate(ctx context.Context) error {
	if _, err := s.db.ExecContext(ctx, `CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL)`); err != nil {
		return err
	}
	var version int
	err := s.db.QueryRowContext(ctx, `SELECT version FROM schema_version`).Scan(&version)
	switch {
	case errors.Is(err, sql.ErrNoRows):
		if _, err := s.db.ExecContext(ctx, `INSERT INTO schema_version (version) VALUES (0)`); err != nil {
			return err
		}
	case err != nil:
		return err
	}
	if version > len(migrations) {
		return fmt.Errorf("the session file is from a newer wuphf-x (schema %d, this one knows %d)", version, len(migrations))
	}
	for next := version; next < len(migrations); next++ {
		tx, err := s.db.BeginTx(ctx, nil)
		if err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, migrations[next]); err != nil {
			tx.Rollback()
			return fmt.Errorf("migration %d: %w", next+1, err)
		}
		if _, err := tx.ExecContext(ctx, `UPDATE schema_version SET version = ?`, next+1); err != nil {
			tx.Rollback()
			return err
		}
		if err := tx.Commit(); err != nil {
			return err
		}
	}
	return nil
}

// Cookies are the stored session cookies; empty when none are stored.
func (s *Store) Cookies(ctx context.Context) (map[string]string, error) {
	rows, err := s.db.QueryContext(ctx, `SELECT name, value FROM cookies`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	cookies := make(map[string]string)
	for rows.Next() {
		var name, value string
		if err := rows.Scan(&name, &value); err != nil {
			return nil, err
		}
		cookies[name] = value
	}
	return cookies, rows.Err()
}

// SetCookies replaces the stored cookies. Empty values are left out.
func (s *Store) SetCookies(ctx context.Context, cookies map[string]string) error {
	return s.inTx(ctx, func(tx *sql.Tx) error {
		if _, err := tx.ExecContext(ctx, `DELETE FROM cookies`); err != nil {
			return err
		}
		for name, value := range cookies {
			if value == "" {
				continue
			}
			if _, err := tx.ExecContext(ctx, `INSERT INTO cookies (name, value) VALUES (?, ?)`, name, value); err != nil {
				return err
			}
		}
		return nil
	})
}

// Account is the linked X account and its XChat keys, as setup recovered
// them with the chat PIN. The keys are base64 P-256 scalars.
type Account struct {
	UserID            string
	ScreenName        string
	DecryptKey        string
	SigningKey        string
	SigningKeyVersion string
}

// Linked reports whether the account has keys to decrypt XChat with.
func (a Account) Linked() bool {
	return a.UserID != "" && (a.DecryptKey != "" || a.SigningKey != "")
}

var accountKeys = []string{"user_id", "screen_name", "decrypt_key", "signing_key", "signing_key_version"}

// Account is the stored account; its fields are empty when nothing is
// linked.
func (s *Store) Account(ctx context.Context) (Account, error) {
	rows, err := s.db.QueryContext(ctx, `SELECT key, value FROM account`)
	if err != nil {
		return Account{}, err
	}
	defer rows.Close()
	var account Account
	for rows.Next() {
		var key, value string
		if err := rows.Scan(&key, &value); err != nil {
			return Account{}, err
		}
		switch key {
		case "user_id":
			account.UserID = value
		case "screen_name":
			account.ScreenName = value
		case "decrypt_key":
			account.DecryptKey = value
		case "signing_key":
			account.SigningKey = value
		case "signing_key_version":
			account.SigningKeyVersion = value
		}
	}
	return account, rows.Err()
}

// SetAccount stores the account. Linking another X account than the one
// stored forgets every conversation key and token, which belong to the old
// account.
func (s *Store) SetAccount(ctx context.Context, account Account) error {
	previous, err := s.Account(ctx)
	if err != nil {
		return err
	}
	return s.inTx(ctx, func(tx *sql.Tx) error {
		if previous.UserID != "" && previous.UserID != account.UserID {
			for _, table := range []string{"conversation_keys", "conversation_keys_not_for_us", "conversation_tokens"} {
				if _, err := tx.ExecContext(ctx, `DELETE FROM `+table); err != nil {
					return err
				}
			}
		}
		values := []string{account.UserID, account.ScreenName, account.DecryptKey, account.SigningKey, account.SigningKeyVersion}
		for i, key := range accountKeys {
			if _, err := tx.ExecContext(ctx, `INSERT INTO account (key, value) VALUES (?, ?)
				ON CONFLICT (key) DO UPDATE SET value = excluded.value`, key, values[i]); err != nil {
				return err
			}
		}
		return nil
	})
}

// ConversationKey is one stored conversation key.
type ConversationKey struct {
	ConversationID string
	KeyVersion     string
	Key            []byte
	CreatedAt      time.Time
	ExpiresAt      *time.Time
}

// ConversationKey is the key of that version, or nil when none is stored.
func (s *Store) ConversationKey(ctx context.Context, conversationID, keyVersion string) (*ConversationKey, error) {
	return s.scanKey(s.db.QueryRowContext(ctx, `SELECT conversation_id, key_version, key, created_at, expires_at
		FROM conversation_keys WHERE conversation_id = ? AND key_version = ?`, conversationID, keyVersion))
}

// ConversationKeys are every stored key of the conversation, for picking the
// latest (key versions are snowflakes, compared by twittermeow's rules).
func (s *Store) ConversationKeys(ctx context.Context, conversationID string) ([]ConversationKey, error) {
	rows, err := s.db.QueryContext(ctx, `SELECT conversation_id, key_version, key, created_at, expires_at
		FROM conversation_keys WHERE conversation_id = ?`, conversationID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var keys []ConversationKey
	for rows.Next() {
		key, err := s.scanKey(rows)
		if err != nil {
			return nil, err
		}
		keys = append(keys, *key)
	}
	return keys, rows.Err()
}

type scanner interface{ Scan(...any) error }

func (s *Store) scanKey(row scanner) (*ConversationKey, error) {
	var key ConversationKey
	var created int64
	var expires sql.NullInt64
	err := row.Scan(&key.ConversationID, &key.KeyVersion, &key.Key, &created, &expires)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	key.CreatedAt = time.UnixMilli(created)
	if expires.Valid {
		at := time.UnixMilli(expires.Int64)
		key.ExpiresAt = &at
	}
	return &key, nil
}

// PutConversationKey stores (or replaces) a conversation key.
func (s *Store) PutConversationKey(ctx context.Context, key ConversationKey) error {
	var expires any
	if key.ExpiresAt != nil {
		expires = key.ExpiresAt.UnixMilli()
	}
	_, err := s.db.ExecContext(ctx, `INSERT INTO conversation_keys (conversation_id, key_version, key, created_at, expires_at)
		VALUES (?, ?, ?, ?, ?)
		ON CONFLICT (conversation_id, key_version) DO UPDATE SET key = excluded.key,
			created_at = excluded.created_at, expires_at = excluded.expires_at`,
		key.ConversationID, key.KeyVersion, key.Key, key.CreatedAt.UnixMilli(), expires)
	return err
}

// DeleteConversationKey forgets a conversation key.
func (s *Store) DeleteConversationKey(ctx context.Context, conversationID, keyVersion string) error {
	_, err := s.db.ExecContext(ctx, `DELETE FROM conversation_keys WHERE conversation_id = ? AND key_version = ?`,
		conversationID, keyVersion)
	return err
}

// KeyNotForUs is the signing key version under which a conversation key was
// found not to be encrypted for this account; empty when it never was.
func (s *Store) KeyNotForUs(ctx context.Context, conversationID, keyVersion string) (string, error) {
	var version string
	err := s.db.QueryRowContext(ctx, `SELECT signing_key_version FROM conversation_keys_not_for_us
		WHERE conversation_id = ? AND key_version = ?`, conversationID, keyVersion).Scan(&version)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return version, err
}

// PutKeyNotForUs records that a conversation key is not encrypted for this
// account under that signing key version.
func (s *Store) PutKeyNotForUs(ctx context.Context, conversationID, keyVersion, signingKeyVersion string) error {
	_, err := s.db.ExecContext(ctx, `INSERT INTO conversation_keys_not_for_us (conversation_id, key_version, signing_key_version)
		VALUES (?, ?, ?)
		ON CONFLICT (conversation_id, key_version) DO UPDATE SET signing_key_version = excluded.signing_key_version`,
		conversationID, keyVersion, signingKeyVersion)
	return err
}

// ConversationToken is the conversation's token; empty when none is stored.
func (s *Store) ConversationToken(ctx context.Context, conversationID string) (string, error) {
	var token string
	err := s.db.QueryRowContext(ctx, `SELECT token FROM conversation_tokens WHERE conversation_id = ?`, conversationID).Scan(&token)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return token, err
}

// PutConversationToken stores the conversation's token.
func (s *Store) PutConversationToken(ctx context.Context, conversationID, token string) error {
	_, err := s.db.ExecContext(ctx, `INSERT INTO conversation_tokens (conversation_id, token) VALUES (?, ?)
		ON CONFLICT (conversation_id) DO UPDATE SET token = excluded.token`, conversationID, token)
	return err
}

func (s *Store) inTx(ctx context.Context, fn func(*sql.Tx) error) error {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	if err := fn(tx); err != nil {
		tx.Rollback()
		return err
	}
	return tx.Commit()
}

// OwnReaction is the owner's current reaction on a message; empty for none.
func (s *Store) OwnReaction(ctx context.Context, conversationID, sequenceID string) (string, error) {
	var emoji string
	err := s.db.QueryRowContext(ctx, `SELECT emoji FROM own_reactions WHERE conversation_id = ? AND sequence_id = ?`,
		conversationID, sequenceID).Scan(&emoji)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return emoji, err
}

// SetOwnReaction records the owner's reaction on a message; empty clears it.
func (s *Store) SetOwnReaction(ctx context.Context, conversationID, sequenceID, emoji string) error {
	if emoji == "" {
		_, err := s.db.ExecContext(ctx, `DELETE FROM own_reactions WHERE conversation_id = ? AND sequence_id = ?`,
			conversationID, sequenceID)
		return err
	}
	_, err := s.db.ExecContext(ctx, `INSERT INTO own_reactions (conversation_id, sequence_id, emoji) VALUES (?, ?, ?)
		ON CONFLICT (conversation_id, sequence_id) DO UPDATE SET emoji = excluded.emoji`, conversationID, sequenceID, emoji)
	return err
}

// MaxSequenceID is the newest XChat sequence id the connector has bridged;
// empty before the first run.
func (s *Store) MaxSequenceID(ctx context.Context) (string, error) {
	var value string
	err := s.db.QueryRowContext(ctx, `SELECT value FROM checkpoints WHERE key = 'max_sequence_id'`).Scan(&value)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return value, err
}

// SetMaxSequenceID records the newest XChat sequence id bridged.
func (s *Store) SetMaxSequenceID(ctx context.Context, sequenceID string) error {
	_, err := s.db.ExecContext(ctx, `INSERT INTO checkpoints (key, value) VALUES ('max_sequence_id', ?)
		ON CONFLICT (key) DO UPDATE SET value = excluded.value`, sequenceID)
	return err
}
