{
  lib,
  rustPlatform,
  makeWrapper,
  git,
  github-linguist,
}:

let
  cargo = lib.importTOML ../Cargo.toml;
  # GitHub Linguist is run with this Ruby and these gems (SPEC §8.6.2).
  inherit (github-linguist) ruby;
  gemPath = lib.concatMapStringsSep ":" (p: "${p}/lib/ruby/gems/${ruby.version.libDir}") [
    github-linguist.deps
    github-linguist
  ];
in
rustPlatform.buildRustPackage {
  pname = "repo-viewer";
  inherit (cargo.package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../build.rs
      ../src
      ../static
      ../templates
      ../tests
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [ makeWrapper ];
  # The integration tests create repositories with git and need Linguist.
  nativeCheckInputs = [
    git
    ruby
  ];
  env.INSTA_UPDATE = "no";
  preCheck = ''
    export GEM_PATH=${gemPath}
  '';

  # git is needed at run time (repository discovery, patches). The
  # user's git on PATH comes first; this one is the fallback. Linguist's Ruby
  # comes first: another Ruby would lack its gems.
  postInstall = ''
    wrapProgram $out/bin/repo-viewer \
      --suffix PATH : ${lib.makeBinPath [ git ]} \
      --prefix PATH : ${lib.makeBinPath [ ruby ]} \
      --prefix GEM_PATH : ${gemPath}
  '';

  passthru = { inherit gemPath ruby; };

  meta = {
    inherit (cargo.package) description;
    mainProgram = "repo-viewer";
    platforms = lib.platforms.linux;
  };
}
