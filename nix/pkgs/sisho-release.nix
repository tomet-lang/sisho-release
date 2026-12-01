{
  craneLib,
  git,
  jujutsu,
}:
let
  src = ../..;

  commonArgs = {
    inherit src;

    pname = "sisho-release";
    version = "0.1.0";
  };

  cargoArtifacts = craneLib.buildDepsOnly commonArgs;
in
craneLib.buildPackage (
  commonArgs
  // {
    inherit cargoArtifacts;

    cargoExtraArgs = "-p sisho-release";

    doCheck = true;
    nativeCheckInputs = [
      git
      jujutsu
    ];
  }
)
