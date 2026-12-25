{
  stdenv,
  fetchurl,
  patchelf,
  makeWrapper,
  lib,
  binaryen,
  ncurses,
  glibc,
}:

stdenv.mkDerivation (finalAttrs: rec {
  pname = "wasi-sdk";
  version = "35";

  src = fetchurl (
    let
      platform =
        if stdenv.hostPlatform.system == "x86_64-linux" then
          {
            os = "x86_64-linux";
            hash = "sha256-koSOPB47qSTYhIkjKrkWr35/8UOundXw5DfuC6TojXI=";
          }
        else if stdenv.hostPlatform.system == "aarch64-linux" then
          {
            os = "arm64-linux";
            hash = "sha256-n4Dxzxqfy80gWprB8Kc7PpebHyGpGDiWlCmk/WQBx20=";
          }
        else if stdenv.hostPlatform.system == "aarch64-darwin" then
          {
            os = "arm64-macos";
            hash = "sha256-JXtsTPH6BgBkGMWefFOlzPfXAgqPGGmN3vVVDBfbMQk=";
          }
        else if stdenv.hostPlatform.system == "x86_64-darwin" then
          {
            os = "x86_64-macos";
            hash = "sha256-ZJm8Ahz+TZEwUF6lTj+iM0yZTbiDkFH7QA7vu+VfO1I=";
          }
        else
          throw "Unsupported platform: ${stdenv.hostPlatform.system}";
    in
    {
      url = "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-${version}/wasi-sdk-${version}.0-${platform.os}.tar.gz";
      inherit (platform) hash;
    }
  );

  nativeBuildInputs = [
    binaryen
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux [
    patchelf
    makeWrapper
  ];

  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [ ncurses ];

  dontBuild = true;
  dontConfigure = true;
  dontStrip = true;
  dontUpdateAutotoolsGnuConfigScripts = true;

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp --no-preserve=links -r * $out/
    runHook postInstall
  '';

  fixupPhase = ''
    runHook preFixup
    ${lib.optionalString stdenv.hostPlatform.isLinux ''
      for executable in clang-23 lld wasm-component-ld llvm-ar llvm-ranlib; do
        patchelf --set-interpreter ${glibc}/lib/ld-linux-x86-64.so.2 "$out/bin/$executable"
      done
      mv "$out/bin/clang-23" "$out/bin/clang-23-unwrapped"
      makeWrapper "$out/bin/clang-23-unwrapped" "$out/bin/clang-23" \
        --set LD_LIBRARY_PATH "$out/lib:${ncurses}/lib"
      rm "$out/bin/clang++"
      makeWrapper "$out/bin/clang-23-unwrapped" "$out/bin/clang++" \
        --add-flags --driver-mode=g++ \
        --set LD_LIBRARY_PATH "$out/lib:${ncurses}/lib"
      for executable in llvm-ar llvm-ranlib; do
        patchelf --set-interpreter ${glibc}/lib/ld-linux-x86-64.so.2 "$out/bin/$executable"
        patchelf --add-rpath ${ncurses}/lib "$out/bin/$executable"
      done
      patchelf --add-needed libtinfo.so.6 "$out/bin/llvm-ar"
    ''}
    find "$out/share/wasi-sysroot/lib" -type f -name "*.so" -print0 | while IFS= read -r -d "" so_file; do
      echo "Optimizing: $so_file"
      temp_file="''${so_file}.tmp"
      wasm-opt "$so_file" -all -O3 --strip-debug --disable-compact-imports -o "$temp_file"
      mv "$temp_file" "$so_file"
    done
    runHook postFixup
  '';

  passthru = {
    target = "wasm32-wasip2";
    cmakeToolchain = "${finalAttrs.finalPackage}/share/cmake/wasi-sdk-p2.cmake";
  };

  meta = with lib; {
    description = "WASI-enabled WebAssembly C/C++ toolchain";
    homepage = "https://github.com/WebAssembly/wasi-sdk";
    license = with licenses; [
      asl20
      mit
    ];
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
      "aarch64-darwin"
      "x86_64-darwin"
    ];
  };
})
