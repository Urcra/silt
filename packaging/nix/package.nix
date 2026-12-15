{
  lib,
  pkgs,
  rustPlatform,
  src,
  rev ? "dirty",
  withWeb ? false,
  withPlugins ? false,
  prebuiltWeb ? null,
  prebuiltPlugins ? null,
}:

rustPlatform.buildRustPackage {
  pname = "silt";
  version = "0.0.1-${rev}";

  inherit src;

  cargoLock = {
    lockFile = src + "/Cargo.lock";
  };

  cargoBuildFlags = [ "-p" "silt-cli" ];
  doCheck = false;

  nativeBuildInputs = [
    pkgs.pkg-config
  ];

  buildInputs = [
    pkgs.openssl
    pkgs.sqlite
  ] ++ lib.optionals pkgs.stdenv.isLinux [
    pkgs.dbus
  ];

  env = {
    SILT_BUILD_CHANNEL = "stable";
    SILT_BUILD_COMMIT = rev;
    SILT_SKIP_WEB_BUILD = if (withWeb || prebuiltWeb != null) then "0" else "1";
    SILT_SKIP_PLUGIN_BUILD = if (withPlugins || prebuiltPlugins != null) then "0" else "1";
  } // lib.optionalAttrs (prebuiltPlugins != null) {
    SILT_PREBUILT_PLUGINS_DIR = "${prebuiltPlugins}";
  };

  preBuild = lib.optionalString (prebuiltWeb != null) ''
    mkdir -p web/dist
    cp -r ${prebuiltWeb}/* web/dist/
  '';

  meta = {
    description = "Self-hostable workspace for coding with agents, with CRDT session sync";
    homepage = "https://github.com/Urcra/silt";
    license = lib.licenses.agpl3Only;
    mainProgram = "silt";
    platforms = lib.platforms.unix;
  };
}
