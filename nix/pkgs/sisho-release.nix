{
  craneLib,
  git,
  jujutsu,
  tomet-convert,
}:
let
  src = ../..;

  commonArgs = {
    inherit src;

    pname = "sisho-release";
    version = "0.2.1";
  };

  cargoArtifacts = craneLib.buildDepsOnly commonArgs;
in
craneLib.buildPackage (
  commonArgs
  // {
    inherit cargoArtifacts;

    cargoTestExtraArgs = "--workspace";

    doCheck = true;
    nativeCheckInputs = [
      git
      jujutsu
      tomet-convert
    ];
    preCheck = ''
      export HOME=$(mktemp -d)
      export XDG_CONFIG_HOME="$HOME/.config"
      mkdir -p "$XDG_CONFIG_HOME"
      export JJ_CONFIG="$HOME/jj-config.toml"
      cat > "$JJ_CONFIG" <<'EOF'
      [user]
      name = "Test User"
      email = "test@example.com"
      EOF
    '';
  }
)
