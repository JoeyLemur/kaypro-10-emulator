#!/usr/bin/env python3
"""Build a native macOS app with its SDL3 library and license notices."""

import argparse
import json
import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
APP_NAME = "Kaypro 10"
EXECUTABLE = "kaypro-10-emulator"
SDL = "libSDL3.0.dylib"
BUNDLED_SDL = f"@executable_path/../Frameworks/{SDL}"
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")


def run(*args, capture=False):
    """Run build tools from the repository and report failures to the caller."""
    return subprocess.run(
        args, cwd=ROOT, check=True, text=True,
        stdout=subprocess.PIPE if capture else None,
    ).stdout


def dependencies(binary):
    """Read install names from the native Mach-O header in link order."""
    lines = run("otool", "-L", binary, capture=True).splitlines()[1:]
    return [line.strip().split(" (compatibility version ", 1)[0] for line in lines]


def check_system_libraries(libraries):
    """Keep the bundle independent of additional libraries from the build host."""
    for library in libraries:
        if not library.startswith(("/usr/lib/", "/System/Library/")):
            raise ValueError(f"Unexpected non-system library {library}")


def bundle_sdl(executable, frameworks, notices):
    """Copy the linked SDL build, make its load path relative, and sign it."""
    libraries = dependencies(executable)
    candidates = [name for name in libraries if Path(name).name.startswith("libSDL3.")]
    if len(candidates) != 1:
        raise ValueError("Expected one linked SDL3 dynamic library")
    install_name = candidates[0]
    check_system_libraries(name for name in libraries if name != install_name)

    source = Path(install_name)
    if not source.is_absolute():
        libdir = run("pkg-config", "--variable=libdir", "sdl3", capture=True).strip()
        source = Path(libdir) / source.name
    source = source.resolve(strict=True)
    check_system_libraries(dependencies(source)[1:])  # The first entry is SDL's own ID.
    shutil.copyfile(source.parent.parent / "LICENSE.txt", notices / "SDL3-LICENSE.txt")

    library = frameworks / SDL
    shutil.copyfile(source, library)
    run("install_name_tool", "-id", BUNDLED_SDL, library)
    run("install_name_tool", "-change", install_name, BUNDLED_SDL, executable)
    run("codesign", "--force", "--sign", "-", library)


def collect_crate_notices(metadata, notices):
    """Keep the published notices from the locked macOS dependency graph."""
    for package in metadata["packages"]:
        if package["id"] == metadata["resolve"]["root"]:
            continue
        source = Path(package["manifest_path"]).parent
        files = {
            path for path in source.iterdir()
            if path.is_file() and path.name.upper().startswith(NOTICE_PREFIXES)
        }
        if package["license_file"]:
            files.add(source / package["license_file"])
        if not files:
            raise ValueError(f"No license notice found for {package['name']}")
        directory = notices / f"{package['name']}-{package['version']}"
        directory.mkdir()
        for path in sorted(files):
            shutil.copyfile(path, directory / path.name)


def build_icon(staging, resources):
    """Compile the artwork at the standard Finder and Retina Dock sizes."""
    iconset = staging / "Kaypro10.iconset"
    iconset.mkdir()
    source = ROOT / "assets" / "macos" / "kaypro-icon.png"
    for points in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            suffix = "@2x" if scale == 2 else ""
            filename = f"icon_{points}x{points}{suffix}.png"
            pixels = str(points * scale)
            run("sips", "-z", pixels, pixels, source, "--out", iconset / filename, capture=True)
    run("iconutil", "-c", "icns", iconset, "-o", resources / "Kaypro10.icns")


def package_app(destination):
    """Stage and verify the bundle before publishing it at a new path."""
    if destination.suffix != ".app" or destination.exists() or destination.is_symlink():
        raise ValueError(f"Choose a new .app path. Got {destination}")
    host = run("rustc", "--print", "host-tuple", capture=True).strip()
    build_options = ("--locked", "--features", "gui")
    run("cargo", "rustc", *build_options, "--target", host, "--release", "--bin",
        EXECUTABLE, "--", "-C", "link-arg=-Wl,-headerpad_max_install_names")
    metadata = json.loads(run(
        "cargo", "metadata", *build_options, "--format-version", "1",
        "--filter-platform", host, capture=True,
    ))
    package = next(p for p in metadata["packages"] if p["id"] == metadata["resolve"]["root"])
    binary = Path(metadata["target_directory"]) / host / "release" / EXECUTABLE

    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".kaypro-app-", dir=destination.parent) as staging:
        staging = Path(staging)
        app = staging / destination.name
        contents = app / "Contents"
        macos = contents / "MacOS"
        frameworks = contents / "Frameworks"
        resources = contents / "Resources"
        notices = resources / "Licenses"
        for directory in (macos, frameworks, notices):
            directory.mkdir(parents=True)
        executable = macos / EXECUTABLE
        shutil.copy(binary, executable)
        shutil.copyfile(ROOT / "THIRD_PARTY.md", notices / "THIRD_PARTY.md")
        shutil.copyfile(ROOT / "assets" / "fonts" / "Inter-OFL.txt", notices / "Inter-OFL.txt")
        collect_crate_notices(metadata, notices)
        bundle_sdl(executable, frameworks, notices)
        build_icon(staging, resources)

        with (contents / "Info.plist").open("wb") as info:
            plistlib.dump({
                "CFBundleDisplayName": APP_NAME,
                "CFBundleExecutable": EXECUTABLE,
                "CFBundleIconFile": "Kaypro10.icns",
                "CFBundleIdentifier": "org.kaypro-10-emulator.kaypro10",
                "CFBundleName": APP_NAME,
                "CFBundlePackageType": "APPL",
                "CFBundleShortVersionString": package["version"],
                "CFBundleVersion": package["version"],
                "NSHighResolutionCapable": True,
            }, info)
        run("codesign", "--force", "--sign", "-", app)
        run("codesign", "--verify", "--deep", "--strict", app)
        if destination.exists() or destination.is_symlink():
            raise ValueError(f"Destination already exists at {destination}")
        app.rename(destination)
    print(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "destination", type=Path, nargs="?", default=ROOT / "target" / "macos" / f"{APP_NAME}.app",
        help="new .app path (default: target/macos/Kaypro 10.app)",
    )
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("This packager runs on macOS")
    try:
        package_app(args.destination.expanduser().absolute())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Could not package Kaypro 10. {error}\n")


if __name__ == "__main__":
    main()
