// Package lifecycle keeps a binary attached to the core's lifecycle stream
// (plan 102) and re-executes it when the core asks for a restart (/restart,
// /update). Every wuphf binary that talks to the core runs Attend next to
// its own work.
package lifecycle

import (
	"context"
	"errors"
	"os"
	"time"

	"github.com/rs/zerolog"
	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/grpc/status"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/process"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/version"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

const (
	minBackoff = time.Second
	maxBackoff = time.Minute
	// An attendance that lasted this long starts the next backoff over.
	steady = 30 * time.Second
)

// Options say where the core is and who this binary is.
type Options struct {
	CoreAddress string
	// Any token the core takes from this binary: its connector or provider
	// token, or the observer token for a plugin.
	Token string
	// The connector, provider or plugin id it runs as.
	Part string
	// What it was started with (process.Capture, first thing in main).
	Image *process.Image

	// dialOptions replace the connection's defaults (tests).
	dialOptions []grpc.DialOption
	// exec re-executes the binary; Image.Exec by default (tests).
	exec func() error
}

// Go attends in the background for a binary running as part, whose core
// token is in the environment variable tokenEnv. image is what main
// captured first thing (nil: restarts from the core are off, logged).
func Go(ctx context.Context, image *process.Image, coreAddress, tokenEnv, part string, logger zerolog.Logger) {
	go Attend(ctx, Options{
		CoreAddress: coreAddress,
		Token:       os.Getenv(tokenEnv),
		Part:        part,
		Image:       image,
	}, logger)
}

// Attend stays attached to the core until ctx ends, attending again with
// backoff while the core is away (restarting, or too old to know the
// stream). On a restart it re-executes the binary; if that fails it logs why
// and stays attached, still running.
func Attend(ctx context.Context, opts Options, logger zerolog.Logger) {
	logger = logger.With().Str("component", "lifecycle").Logger()
	if opts.Image == nil {
		logger.Error().Err(errNoImage).Msg("restarts from the core are off")
		return
	}
	if opts.exec == nil {
		opts.exec = opts.Image.Exec
	}
	backoff := minBackoff
	for ctx.Err() == nil {
		started := time.Now()
		restart, err := attendOnce(ctx, opts)
		if restart {
			logger.Info().Msg("the core asked for a restart; re-executing")
			err := opts.exec()
			logger.Error().Err(err).Msg("could not re-execute; still running")
			continue
		}
		if ctx.Err() != nil {
			return
		}
		if status.Code(err) == codes.Unimplemented {
			logger.Debug().Msg("the core has no lifecycle stream (older than 0.6); restart this binary by hand")
		} else {
			logger.Debug().Err(err).Msg("lifecycle stream ended; attending again")
		}
		if time.Since(started) > steady {
			backoff = minBackoff
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(backoff):
		}
		if backoff *= 2; backoff > maxBackoff {
			backoff = maxBackoff
		}
	}
}

// attendOnce attends until the stream ends; true when it ended with a
// restart.
func attendOnce(ctx context.Context, opts Options) (bool, error) {
	options := opts.dialOptions
	if options == nil {
		options = []grpc.DialOption{grpc.WithTransportCredentials(insecure.NewCredentials())}
	}
	options = append(options, coreclient.WithToken(opts.Token))
	connection, err := grpc.NewClient(opts.CoreAddress, options...)
	if err != nil {
		return false, err
	}
	defer connection.Close()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	stream, err := wuphfpb.NewLifecycleTransportClient(connection).Attend(ctx, &wuphfpb.AttendRequest{
		Binary:  opts.Image.Binary(),
		Version: version.Version,
		Part:    opts.Part,
	})
	if err != nil {
		return false, err
	}
	for {
		signal, err := stream.Recv()
		if err != nil {
			return false, err
		}
		if signal.GetRestart() != nil {
			return true, nil
		}
	}
}

// errNoImage is Attend without an image to re-execute.
var errNoImage = errors.New("lifecycle: no process image")
