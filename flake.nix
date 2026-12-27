{
  description = "my-music";

  inputs = {
    # nixpkgs-unstable (not nixos-unstable) so darwin builds are cached too
    nixpkgs.url = "github:nixos/nixpkgs/nixpkgs-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs = { self, nixpkgs, crane }:
    let
      lib = nixpkgs.lib;

      # Link nixpkgs' libraries rather than building the vendored copies.
      # Shared by the package and the dev shell so cargo behaves the same in both.
      nativeLibEnv = {
        AWS_LC_SYS_USE_SYSTEM = "1";
        LIBSQLITE3_SYS_USE_PKG_CONFIG = "1";
        ZSTD_SYS_USE_PKG_CONFIG = "1";
      };

      perSystem = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          craneLib = crane.mkLib pkgs;
          inherit (craneLib.crateNameFromCargoToml { cargoToml = ./Cargo.toml; }) version;

          web = pkgs.stdenv.mkDerivation (finalAttrs: {
            pname = "my-music-web";
            inherit version;
            src = lib.cleanSource ./web;
            nativeBuildInputs = [ pkgs.nodejs_24 pkgs.pnpm_12 pkgs.pnpmConfigHook ];
            pnpmDeps = pkgs.fetchPnpmDeps {
              inherit (finalAttrs) pname version src;
              pnpm = pkgs.pnpm_12;
              fetcherVersion = 5;
              # Update when web/pnpm-lock.yaml changes: the build error prints the new hash
              hash = "sha256-aCO0EADnDidiA66bxQWDdbvxC5DTycr9JRGRurAQIYU=";
            };
            buildPhase = ''
              runHook preBuild
              pnpm run build
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              cp -r dist $out
              runHook postInstall
            '';
          });

          # Tools my-music shells out to at runtime
          runtimePath = [
            pkgs.ffmpeg
            pkgs.yt-dlp
            pkgs.deno # yt-dlp uses it for YouTube's JS challenges
            (pkgs.python3.withPackages (ps: [ ps.mutagen ])) # for self-updated yt-dlp
            pkgs.coreutils # nice
          ];

          commonArgs = nativeLibEnv // {
            pname = "my-music";
            inherit version;
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml ./Cargo.lock ./sqlx.toml ./.cargo
                ./src ./migrations
                # Cargo wants every member's manifest, but the server uses none
                # of their code, so changing it doesn't rebuild the server
                ./player/Cargo.toml ./app/Cargo.toml ./cd/Cargo.toml
              ];
            };
            postPatch = ''
              for member in player app cd; do
                mkdir -p $member/src
                touch $member/src/lib.rs
              done
            '';
            strictDeps = true;
            cargoExtraArgs = "--locked -p my-music";
            # cmake builds the bundled libopus (opusic-sys)
            nativeBuildInputs = [ pkgs.pkg-config pkgs.cmake ];
            dontUseCmakeConfigure = true;
            # rust-jemalloc-sys's setup hook points tikv-jemalloc-sys at it
            buildInputs = [ pkgs.sqlite pkgs.aws-lc pkgs.zstd pkgs.rust-jemalloc-sys ];
          };

          # Dependencies alone, so they stay cached until Cargo.lock changes
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;

          # For compiling my-music itself, in the package and in its tests
          crateArgs = commonArgs // {
            inherit cargoArtifacts;
            nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ pkgs.sqlite ];

            # sqlx's query! macros check queries against a real database at
            # compile time, so build a throwaway one from the migrations.
            preBuild = ''
              mkdir -p "$TMPDIR/db"
              for f in $(printf "%s\n" migrations/*.sql | sort -V); do
                sqlite3 "$TMPDIR/db/db" < "$f"
              done
              export DATABASE_URL="sqlite://$TMPDIR/db/db"
            '';
          };

          server = craneLib.buildPackage (crateArgs // {
            pname = "my-music-server";

            # LTO between this crate's own codegen units is a fifth of its
            # compile. Only skipped here, dependencies keep it
            cargoBuildCommand = "cargoWithProfile rustc";
            cargoExtraArgs = "${commonArgs.cargoExtraArgs} -- -Clto=off";

            # Compiling the tests rebuilds the whole crate, a third of every
            # deploy. They run in `nix flake check` instead
            doCheck = false;

            meta.mainProgram = "my-music";
          });

          # Put together separately so web changes don't recompile the server
          my-music = pkgs.runCommand "my-music-${version}" {
            pname = "my-music";
            inherit version;
            nativeBuildInputs = [ pkgs.makeWrapper ];
            meta.mainProgram = "my-music";
          } ''
            mkdir -p $out/bin $out/share
            # Copied, not symlinked: the static file handler rejects
            # paths that resolve outside web_dir
            cp -r --no-preserve=mode ${web} $out/share/my-music-web
            makeWrapper ${lib.getExe server} $out/bin/my-music \
              --prefix PATH : ${lib.makeBinPath runtimePath}
          '';
        in {
          packages = {
            inherit my-music server web;
            default = my-music;
          };

          checks = {
            inherit my-music;
            my-music-tests = craneLib.cargoTest crateArgs;
          };

          # `nix develop`: rust toolchain, the same native libs as the package,
          # and the tools my-music runs, so `cargo run` works like the deployed build
          devShells.default = craneLib.devShell (nativeLibEnv // {
            inputsFrom = [ server ];
            packages = runtimePath ++ [
              pkgs.rust-analyzer
              pkgs.sqlx-cli
              pkgs.sqlite
              pkgs.nodejs_24
              pkgs.pnpm_12
            ];
          });
        };

      outputsBySystem = lib.genAttrs
        [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" "x86_64-darwin" ]
        perSystem;
    in {
      packages = lib.mapAttrs (_: o: o.packages) outputsBySystem;
      devShells = lib.mapAttrs (_: o: o.devShells) outputsBySystem;
      checks = lib.mapAttrs (_: o: o.checks) outputsBySystem;

      nixosModules.default = { config, lib, pkgs, ... }:
        let
          cfg = config.services.my-music;
          json = pkgs.formats.json { };
          stateDir = "/var/lib/my-music";
          settingsFile = json.generate "my-music-settings.json" cfg.settings;
        in {
          options.services.my-music = {
            enable = lib.mkEnableOption "my-music";

            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
              description = "The my-music package to use.";
            };

            settings = lib.mkOption {
              type = lib.types.submodule {
                freeformType = json.type;
                options = {
                  domain = lib.mkOption {
                    type = lib.types.str;
                    example = "https://music.example.org";
                    description = "Public URL my-music is served at.";
                  };
                  listen_addr = lib.mkOption {
                    type = lib.types.str;
                    default = "127.0.0.1:8014";
                    description = "Address to listen on.";
                  };
                };
              };
              default = { };
              description = ''
                Non-secret settings for my-music-config.json. Secrets
                (jwt_secret, init_password, init_storage_backend...) go in
                secretSettingsFile instead, so they stay out of the nix store.
              '';
            };

            secretSettingsFile = lib.mkOption {
              type = lib.types.nullOr lib.types.path;
              default = null;
              description = ''
                JSON file deep-merged over settings at service start, e.g. a
                sops-nix template. Use it for jwt_secret, init_username,
                init_password and init_storage_backend.
              '';
            };

            memoryMax = lib.mkOption {
              type = lib.types.str;
              default = "2G";
              description = "systemd MemoryMax for the service.";
            };
          };

          config = lib.mkIf cfg.enable {
            services.my-music.settings = {
              data_dir = lib.mkDefault stateDir;
              web_dir = lib.mkDefault "${cfg.package}/share/my-music-web";
              yt_dlp_cookies_path = lib.mkDefault "${stateDir}/cookies.txt";
            };

            users.users.my-music = {
              isSystemUser = true;
              group = "my-music";
              home = stateDir;
            };
            users.groups.my-music = { };

            systemd.services.my-music = {
              description = "my-music";
              wantedBy = [ "multi-user.target" ];
              after = [ "network-online.target" ];
              wants = [ "network-online.target" ];
              restartTriggers = [ settingsFile ];
              # my-music reads ./my-music-config.json, so assemble it in the
              # runtime dir (private to the service) and run from there.
              preStart = ''
                ${if cfg.secretSettingsFile == null then ''
                  cp ${settingsFile} my-music-config.json
                '' else ''
                  ${lib.getExe pkgs.jq} -s '.[0] * .[1]' ${settingsFile} ${cfg.secretSettingsFile} \
                    > my-music-config.json
                ''}
              '';
              serviceConfig = {
                ExecStart = lib.getExe cfg.package;
                User = "my-music";
                Group = "my-music";
                StateDirectory = "my-music";
                RuntimeDirectory = "my-music";
                RuntimeDirectoryMode = "0700";
                WorkingDirectory = "/run/my-music";
                UMask = "0077";
                Restart = "on-failure";
                RestartSec = 2;
                NoNewPrivileges = true;
                ProtectSystem = "strict";
                ProtectHome = true;
                PrivateTmp = true;
                PrivateDevices = true;
                ProtectKernelTunables = true;
                ProtectKernelModules = true;
                ProtectControlGroups = true;
                RestrictAddressFamilies = [ "AF_INET" "AF_INET6" "AF_UNIX" "AF_NETLINK" ];
                LockPersonality = true;
                MemoryMax = cfg.memoryMax;
              };
            };
          };
        };
    };
}
