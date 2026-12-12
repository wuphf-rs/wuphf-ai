# Every wuphf binary as a Nix package, each stamped with the workspace version
# (`<binary> --version`), named as releases and scripts/build-release.sh name
# them. `wuphf` holds them all.
{
  lib,
  craneLib,
  buildGoModule,
  symlinkJoin,
  makeWrapper,
  protobuf,
  ffmpeg,
  imagemagick,
}:
let
  version = (lib.importTOML ../Cargo.toml).workspace.package.version;

  # Only what the builds read, so a change to docs or scripts rebuilds nothing.
  source =
    paths:
    lib.fileset.toSource {
      root = ../.;
      fileset = lib.fileset.unions (map (path: ../. + "/${path}") paths);
    };
  rustSource = source [
    "Cargo.toml"
    "Cargo.lock"
    "crates"
    "migrations"
    "release/minisign.pub"
    # Built into wuphf-server (crates/wuphf-update/build.rs, plan 097).
    "release/notes"
  ];
  # A Go package's own module and the local modules every one replaces, so
  # a change to one connector leaves the others' builds cached (plan 101).
  goSource =
    module:
    source [
      module
      "connectors/shared"
      "proto/go"
    ];

  meta = {
    homepage = "https://github.com/wuphf-rs/wuphf-ai";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
  };

  # The Rust builds are crane's (plan 101): each in two derivations, the
  # dependencies (`buildDepsOnly`, from the manifests and the lock file only)
  # and wuphf's own crates on top. The dependencies change only with a lock
  # file, so CI fetches them from the cache instead of compiling ~300 crates
  # per package on every push. Each package's dependency build and its own
  # build share their arguments: any difference (features, flags, env) would
  # make the second rebuild the first.

  # The core: wuphf-server (the wuphf-cli crate), wuphf-tui and wuphf-nvim.
  serverArgs = {
    pname = "wuphf-server";
    inherit version;
    src = rustSource;
    strictDeps = true;
    # botconf comes from git, pinned by the lock file; crane fetches it by rev.
    cargoExtraArgs = "--locked -p wuphf-cli -p wuphf-tui -p wuphf-nvim";
    nativeBuildInputs = [ protobuf ];
    # The workspace's tests run in CI (cargo test), not in every build.
    doCheck = false;
  };
  wuphf-server = craneLib.buildPackage (
    serverArgs
    // {
      cargoArtifacts = craneLib.buildDepsOnly serverArgs;
      postInstall = ''
        mv $out/bin/wuphf-cli $out/bin/wuphf-server
      '';
      meta = meta // {
        description = "wuphf core: routing, identity, storage, the TUI and the Neovim sidecar";
        mainProgram = "wuphf-server";
      };
    }
  );

  # Its own Cargo workspace (its SQLite cannot share the core's graph); it
  # builds the core's crates by path. The workspace is not at the source's
  # root, so both builds start in it (crane's "workspace not at source root").
  whatsappRustArgs = {
    pname = "wuphf-whatsapp-rust";
    inherit version;
    src = source [
      "Cargo.toml"
      "crates"
      "migrations"
      "release/minisign.pub"
      "connectors/whatsapp-rust"
    ];
    cargoLock = ../connectors/whatsapp-rust/Cargo.lock;
    cargoToml = ../connectors/whatsapp-rust/Cargo.toml;
    postUnpack = ''
      cd $sourceRoot/connectors/whatsapp-rust
      sourceRoot="."
    '';
    strictDeps = true;
    cargoExtraArgs = "--locked";
    nativeBuildInputs = [ protobuf ];
    # whatsapp-rust's default "simd" feature is nightly-only (portable_simd).
    env.RUSTC_BOOTSTRAP = 1;
    doCheck = false;
  };
  wuphf-whatsapp-rust = craneLib.buildPackage (
    whatsappRustArgs
    // {
      cargoArtifacts = craneLib.buildDepsOnly whatsappRustArgs;
      postInstall = ''
        mv $out/bin/wuphf-connector-whatsapp $out/bin/wuphf-whatsapp-rust
      '';
      meta = meta // {
        description = "wuphf WhatsApp connector (whatsapp-rust)";
        mainProgram = "wuphf-whatsapp-rust";
      };
    }
  );

  go =
    {
      binary,
      module,
      vendorHash,
      cgo ? false,
      description,
      extra ? { },
    }:
    buildGoModule (
      {
        pname = binary;
        inherit version vendorHash;
        src = goSource module;
        modRoot = module;
        subPackages = [ "cmd/${binary}" ];
        env.CGO_ENABLED = if cgo then 1 else 0;
        ldflags = [
          "-s"
          "-w"
          "-X github.com/wuphf-rs/wuphf-ai/connectors/shared/version.Version=${version}"
        ];
        doCheck = false;
        meta = meta // {
          inherit description;
          mainProgram = binary;
        };
      }
      // extra
    );

  wuphf-telegram = go {
    binary = "wuphf-telegram";
    module = "connectors/telegram";
    vendorHash = "sha256-X1b/DAmcMtxzOcbMc8oNtj124mnu/OOu9Aqz1bw4+f8=";
    description = "wuphf Telegram connector";
  };
  wuphf-whatsapp = go {
    binary = "wuphf-whatsapp";
    module = "connectors/whatsapp";
    vendorHash = "sha256-aLl9yjFQEdfON/gM4lYKhBswpj5HZPf08dWcSfONRdo=";
    cgo = true;
    description = "wuphf WhatsApp connector (whatsmeow)";
  };
  wuphf-instagram = go {
    binary = "wuphf-instagram";
    module = "connectors/instagram";
    vendorHash = "sha256-617zmQHLoc7E7wDfOl6MLO39khGoZny+5l6fi/2QGro=";
    description = "wuphf Instagram connector";
  };
  wuphf-x = go {
    binary = "wuphf-x";
    module = "connectors/x";
    vendorHash = "sha256-wJUn7twLS0Bj9IottIKZ1dQJnzkS/xSSiYUJzTXv1fE=";
    # The session file is SQLite (mattn/go-sqlite3).
    cgo = true;
    description = "wuphf X connector (XChat, mautrix-twitter)";
  };
  wuphf-mediaconv = go {
    binary = "wuphf-mediaconv";
    module = "providers/mediaconv";
    vendorHash = "sha256-6XYscP2TLjLrUtTg3JR+Br+eY4CjCPtjkHZ9DNEK+og=";
    cgo = true;
    description = "wuphf sticker converter (media.convert@1)";
    # It runs ffmpeg and ImageMagick.
    extra = {
      nativeBuildInputs = [ makeWrapper ];
      postInstall = ''
        wrapProgram $out/bin/wuphf-mediaconv \
          --prefix PATH : ${
            lib.makeBinPath [
              ffmpeg
              imagemagick
            ]
          }
      '';
    };
  };
  wuphf-misc = go {
    binary = "wuphf-misc";
    module = "misc";
    vendorHash = "sha256-sX1oLAQPiKISSibvhU9olch+AnoeQeqqUp12YlcojEE=";
    description = "wuphf-misc: features that are not bridging";
  };
in
{
  inherit
    wuphf-server
    wuphf-whatsapp-rust
    wuphf-telegram
    wuphf-whatsapp
    wuphf-instagram
    wuphf-x
    wuphf-mediaconv
    wuphf-misc
    ;
  wuphf = symlinkJoin {
    name = "wuphf-${version}";
    paths = [
      wuphf-server
      wuphf-whatsapp-rust
      wuphf-telegram
      wuphf-whatsapp
      wuphf-instagram
      wuphf-x
      wuphf-mediaconv
      wuphf-misc
    ];
    meta = meta // {
      description = "Every wuphf binary";
      mainProgram = "wuphf-server";
    };
  };
}
