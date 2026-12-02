#!/usr/bin/env python3
"""Package a native release binary with the pinned Vosk runtime and model."""

import argparse
import ctypes
import hashlib
import os
import plistlib
import platform
import shutil
import subprocess
import tempfile
import tomllib
import urllib.request
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
NAME = "SkyNet Signal"
EXECUTABLE = "skynet-signal-client"
MODEL = "vosk-model-small-ru-0.22"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
VOSK_RELEASE = "https://github.com/alphacep/vosk-api/releases/download/v0.3.45"
WINDOWS_DLLS = (
    "libvosk.dll", "libgcc_s_seh-1.dll", "libstdc++-6.dll", "libwinpthread-1.dll",
)
DOWNLOADS = {
    f"{MODEL}.zip": (
        "961d5ff98a17f4aa6de69864d0aa71fa5bac682301d2b5d17a3f24c5c99a46d4",
        f"https://alphacephei.com/vosk/models/{MODEL}.zip?download=1",
        f"https://alphacephei.com/vosk/models/{MODEL}.zip",
    ),
    "vosk-win64.zip": (
        "f1dcc9cca460630f81ea8f71794f69c80bed6556d2a4e6237b5785e1d2dff34b",
        f"{VOSK_RELEASE}/vosk-win64-0.3.45.zip",
    ),
    "vosk-linux.zip": (
        "bbdc8ed85c43979f6443142889770ea95cbfbc56cffb5c5dcd73afa875c5fbb2",
        f"{VOSK_RELEASE}/vosk-linux-x86_64-0.3.45.zip",
    ),
    "vosk.jar": (
        "9e38e96e4448a41d889bb254b2f8424945554945c6e77e1cd97a3d8633fac2ba",
        "https://repo.maven.apache.org/maven2/com/alphacephei/vosk/0.3.45/vosk-0.3.45.jar",
    ),
    "Vosk-LICENSE.txt": (
        "bb618af833c817ab01c1564bd3ec75ba4b4f9cf30910a4a2168e30a674ee8cc6",
        "https://raw.githubusercontent.com/alphacep/vosk-api/cf2560c9f8a49d3d366b433fdabd78c518231bec/COPYING",
    ),
    "appimagetool-x86_64.AppImage": (
        "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
        "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage",
    ),
    "runtime-x86_64": (
        "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
        "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64",
    ),
}


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def download(cache, name):
    sha, *urls = DOWNLOADS[name]
    path = cache / name
    if path.is_file() and digest(path) == sha:
        return path
    for url in urls * 2:
        try:
            with tempfile.NamedTemporaryFile(dir=cache, delete=False) as output:
                pending = Path(output.name)
                try:
                    with urllib.request.urlopen(url, timeout=30) as response:
                        shutil.copyfileobj(response, output)
                    output.close()  # Windows cannot rename an open file.
                    if digest(pending) != sha:
                        raise ValueError(f"SHA-256 mismatch: {url}")
                    pending.replace(path)
                    return path
                finally:
                    output.close()
                    pending.unlink(missing_ok=True)
        except (OSError, ValueError) as error:
            print(f"{name}: {error}", flush=True)
    raise SystemExit(f"Could not download and verify {name}")


def unpack_member(archive, member, output):
    with ZipFile(archive) as source, source.open(member) as content, output.open("wb") as file:
        shutil.copyfileobj(content, file)


def add_resources(cache, folder):
    folder.mkdir(parents=True, exist_ok=True)
    models = folder / "models"
    models.mkdir()
    with ZipFile(download(cache, f"{MODEL}.zip")) as source:
        source.extractall(models)
    if not (models / MODEL / "conf/model.conf").is_file():
        raise SystemExit("Vosk model archive does not match the application layout")
    shutil.copy2(download(cache, "Vosk-LICENSE.txt"), folder)
    shutil.copy2(ROOT / "assets/Onest-LICENSE.txt", folder)


def check_vosk(library, resources):
    dll_search = os.add_dll_directory(str(library.parent)) if os.name == "nt" else None
    vosk = None
    try:
        vosk = ctypes.CDLL(str(library))
        vosk.vosk_model_new.argtypes = [ctypes.c_char_p]
        vosk.vosk_model_new.restype = ctypes.c_void_p
        vosk.vosk_model_free.argtypes = [ctypes.c_void_p]
        vosk.vosk_model_free.restype = None
        vosk.vosk_recognizer_new.argtypes = [ctypes.c_void_p, ctypes.c_float]
        vosk.vosk_recognizer_new.restype = ctypes.c_void_p
        vosk.vosk_recognizer_free.argtypes = [ctypes.c_void_p]
        vosk.vosk_recognizer_free.restype = None
        model = vosk.vosk_model_new(os.fsencode(resources / "models" / MODEL))
        if not model:
            raise SystemExit("Packaged Vosk could not load its model")
        try:
            recognizer = vosk.vosk_recognizer_new(model, 16000)
            if not recognizer:
                raise SystemExit("Packaged Vosk could not start a recognizer")
            vosk.vosk_recognizer_free(recognizer)
        finally:
            vosk.vosk_model_free(model)
    finally:
        if dll_search is not None:
            from _ctypes import FreeLibrary

            if vosk is not None:
                FreeLibrary(vosk._handle)
            dll_search.close()


def windows(binary, cache, stage, output):
    folder = stage / NAME
    add_resources(cache, folder)
    shutil.copy2(binary, folder / f"{EXECUTABLE}.exe")
    archive = download(cache, "vosk-win64.zip")
    for name in WINDOWS_DLLS:
        unpack_member(archive, f"vosk-win64-0.3.45/{name}", folder / name)
    check_vosk(folder / "libvosk.dll", folder)
    return Path(shutil.make_archive(str(output / "SkyNet-Signal-windows-x86_64"), "zip", stage, NAME))


def macos(binary, cache, stage, output):
    app = stage / f"{NAME}.app"
    contents = app / "Contents"
    executable_dir = contents / "MacOS"
    executable_dir.mkdir(parents=True)
    framework_dir = contents / "Frameworks"
    framework_dir.mkdir()
    shutil.copy2(binary, executable_dir / EXECUTABLE)
    library = framework_dir / "libvosk.dylib"
    unpack_member(download(cache, "vosk.jar"), "darwin/libvosk.dylib", library)
    add_resources(cache, contents / "Resources")
    check_vosk(library, contents / "Resources")
    with (contents / "Info.plist").open("wb") as file:
        plistlib.dump({
            "CFBundleIdentifier": "com.skynet.signal.client",
            "CFBundleExecutable": EXECUTABLE,
            "CFBundleName": NAME,
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": VERSION,
            "CFBundleVersion": VERSION,
            "LSMinimumSystemVersion": "13.0",
            "NSHighResolutionCapable": True,
            "NSMicrophoneUsageDescription": "SkyNet Signal записывает разговоры во время открытой рабочей смены.",
        }, file)
    identity = os.environ.get("SIGNAL_CODESIGN_IDENTITY")
    sign = ["codesign", "--force", "--sign", identity or "-"]
    if identity:
        sign += ["--timestamp", "--options", "runtime"]
    subprocess.run([*sign, library], check=True)
    subprocess.run([*sign, "--entitlements", ROOT / "scripts/macos-entitlements.plist", app], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    (stage / "Applications").symlink_to("/Applications")
    artifact = output / "SkyNet-Signal-macos-arm64.dmg"
    subprocess.run([
        "hdiutil", "create", "-ov", "-format", "UDZO", "-volname", NAME, "-srcfolder", stage, artifact,
    ], check=True)
    if identity:
        subprocess.run(["codesign", "--force", "--timestamp", "--sign", identity, artifact], check=True)
    return artifact


def linux(binary, cache, stage, output):
    folder = stage / "usr/bin"
    add_resources(cache, folder)
    shutil.copy2(binary, folder / EXECUTABLE)
    library = folder / "libvosk.so"
    unpack_member(download(cache, "vosk-linux.zip"), "vosk-linux-x86_64-0.3.45/libvosk.so", library)
    check_vosk(library, folder)
    libraries = stage / "usr/lib"
    libraries.mkdir()
    for package, soname in (
        ("libxkbcommon0", "libxkbcommon.so.0"),
        ("libxkbcommon-x11-0", "libxkbcommon-x11.so.0"),
        ("libxcb-xkb1", "libxcb-xkb.so.1"),
    ):
        shutil.copy2(Path("/usr/lib/x86_64-linux-gnu") / soname, libraries)
        shutil.copy2(Path("/usr/share/doc") / package / "copyright", folder / f"{package}-LICENSE.txt")
    launcher = stage / "AppRun"
    launcher.write_text(
        '#!/bin/sh\nset -eu\nhere=$(dirname -- "$(readlink -f -- "$0")")\n'
        'export LD_LIBRARY_PATH="$here/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"\n'
        f'exec "$here/usr/bin/{EXECUTABLE}" "$@"\n',
        encoding="utf-8",
    )
    launcher.chmod(0o755)
    shutil.copy2(ROOT / "assets/skynet-signal.svg", stage)
    (stage / "skynet-signal.desktop").write_text(
        "[Desktop Entry]\nType=Application\nName=SkyNet Signal\nExec=skynet-signal-client\n"
        "Icon=skynet-signal\nTerminal=false\nCategories=Office;\n",
        encoding="utf-8",
    )
    tool = download(cache, "appimagetool-x86_64.AppImage")
    tool.chmod(0o755)
    artifact = output / "SkyNet-Signal-linux-x86_64.AppImage"
    subprocess.run(
        [tool, "--appimage-extract-and-run", "--runtime-file", download(cache, "runtime-x86_64"), stage, artifact],
        env={**os.environ, "ARCH": "x86_64"},
        check=True,
    )
    artifact.chmod(0o755)
    return artifact


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, default=Path("dist"))
    parser.add_argument("--cache", type=Path, default=ROOT / "target/package-cache")
    args = parser.parse_args()
    packages = {("Windows", "amd64"): windows, ("Darwin", "arm64"): macos, ("Linux", "x86_64"): linux}
    system = (platform.system(), platform.machine().lower())
    if system not in packages:
        parser.error(f"No package definition for {system}")
    for path in (args.output, args.cache):
        path.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as directory:
        artifact = packages[system](args.binary.resolve(strict=True), args.cache.resolve(), Path(directory), args.output.resolve())
    print(f"{digest(artifact)}  {artifact}", flush=True)


if __name__ == "__main__":
    main()
