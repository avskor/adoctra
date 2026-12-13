"""Build and package the desktop editor on the host OS (Python 3.11+)."""
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
DESKTOP = HERE.parent
ROOT = DESKTOP.parent
APP = "adoctra-desktop"
BUNDLE = "io.github.avskor.adoctra"
VERSION = tomllib.loads((DESKTOP / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]


def output(*args, cwd=DESKTOP):
    return subprocess.check_output(args, cwd=cwd, encoding="utf-8").strip()


def licenses(dest, packages):
    shutil.copytree(DESKTOP / "licenses", dest)
    for path in ("LICENSE-MIT", "LICENSE-APACHE", "crates/adoctra-highlight/LICENSE-rouge",
                 "crates/adoctra-ext-diagram/LICENSE-third-party"):
        shutil.copyfile(ROOT / path, dest / Path(path).name)
    # Include the exact versions and source locations even for crates
    # (including Stylo) that don't ship a standalone LICENSE file.
    with (dest / "THIRD-PARTY.txt").open("w", encoding="utf-8") as file:
        print("Adoctra desktop — Rust dependencies\n"
              "MPL-2.0 components including Stylo are used unmodified.\n"
              "Their source code is available at the URLs below.\n"
              "See MPL-2.0.txt for the license terms.", file=file)
        for package in packages:
            if not package["source"]:
                continue
            name, version = package["name"], package["version"]
            print(f"\n{name} {version}   {package['license'] or ''}\n"
                  f"https://crates.io/api/v1/crates/{name}/{version}/download", file=file)
            root = Path(package["manifest_path"]).parent
            for path in sorted(root.iterdir()):
                if path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE")) and path.is_file():
                    print(path.read_text("utf-8", errors="replace"), file=file)


def install(binary, dest):
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(binary, dest)
    dest.chmod(0o755)


def linux(stage, binary, packages, target):
    root = stage / "debian" / APP
    exe = root / "usr/bin" / APP
    install(binary, exe)
    for source, dest in (
        (HERE / f"{APP}.desktop", "applications/" + APP + ".desktop"),
        (HERE / f"{APP}.xml", "mime/packages/" + APP + ".xml"),
        (DESKTOP / "assets/adoctra.svg", "icons/hicolor/scalable/apps/" + APP + ".svg"),
    ):
        path = root / "usr/share" / dest
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, path)
    licenses(root / "usr/share/doc" / APP, packages)
    # Compute ABI requirements from the linked binary on the build host.
    (stage / "debian/control").write_text(f"Source: {APP}\n", encoding="utf-8")
    deps = output("dpkg-shlibdeps", "-O", exe, cwd=stage).removeprefix("shlibs:Depends=")
    arch = output("dpkg", "--print-architecture")
    (root / "DEBIAN").mkdir()
    (root / "DEBIAN/control").write_text(
        f"Package: {APP}\nVersion: {VERSION}\nArchitecture: {arch}\n"
        "Section: editors\nPriority: optional\n"
        "Maintainer: Adoctra contributors <avskor@users.noreply.github.com>\n"
        "Homepage: https://github.com/avskor/adoctra\n"
        f"Depends: {deps}, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-6, shared-mime-info, desktop-file-utils, hicolor-icon-theme\n"
        "Recommends: mesa-vulkan-drivers\n"
        "Description: AsciiDoc editor with live preview and HTML and DOCX export\n",
        encoding="utf-8")
    subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "-z5", "--build", root, target], check=True)
    subprocess.run(["dpkg-deb", "--info", target], check=True)


def windows(stage, binary, packages, target):
    install(binary, stage / binary.name)
    licenses(stage / "licenses", packages)
    compiler = shutil.which("ISCC") or Path(os.environ["ProgramFiles(x86)"]) / "Inno Setup 6/ISCC.exe"
    subprocess.run([compiler, f"/DVersion={VERSION}", f"/DStage={stage}",
                    f"/O{target.parent}", f"/F{target.stem}", HERE / "windows.iss"], check=True)


def macos(stage, binary, packages, target):
    app = stage / "Adoctra.app"
    contents = app / "Contents"
    install(binary, contents / "MacOS" / APP)
    licenses(contents / "Resources/licenses", packages)
    iconset = stage / "Adoctra.iconset"
    iconset.mkdir()
    for points in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            pixels = str(points * scale)
            name = f"icon_{points}x{points}" + ("@2x" if scale == 2 else "") + ".png"
            subprocess.run(["sips", "-z", pixels, pixels, DESKTOP / "assets/adoctra.png",
                            "--out", iconset / name], check=True)
    subprocess.run(["iconutil", "-c", "icns", iconset,
                    "-o", contents / "Resources/Adoctra.icns"], check=True)
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": BUNDLE, "CFBundleName": "Adoctra",
        "CFBundleVersion": VERSION, "CFBundleShortVersionString": VERSION,
        "CFBundleExecutable": APP, "CFBundlePackageType": "APPL",
        "NSHighResolutionCapable": True,
        "CFBundleIconFile": "Adoctra.icns",
        "CFBundleDocumentTypes": [{
            "CFBundleTypeName": "AsciiDoc", "CFBundleTypeRole": "Editor",
            "LSHandlerRank": "Alternate", "LSItemContentTypes": ["org.asciidoc.asciidoc"],
        }],
        "UTImportedTypeDeclarations": [{
            "UTTypeIdentifier": "org.asciidoc.asciidoc",
            "UTTypeDescription": "AsciiDoc", "UTTypeConformsTo": ["public.plain-text"],
            "UTTypeTagSpecification": {"public.filename-extension": ["adoc"],
                                       "public.mime-type": "text/asciidoc"},
        }],
    }))
    subprocess.run(["codesign", "--force", "--sign", "-", app], check=True)
    subprocess.run(["codesign", "--verify", "--strict", app], check=True)
    subprocess.run(["pkgbuild", "--component", app, "--install-location", "/Applications",
                    "--identifier", BUNDLE, "--version", VERSION, target], check=True)
    subprocess.run(["pkgutil", "--payload-files", target], check=True)


def main():
    host = next(line.split()[1] for line in output("rustc", "-vV").splitlines() if line.startswith("host:"))
    package, suffix = {
        "x86_64-unknown-linux-gnu": (linux, "deb"),
        "aarch64-unknown-linux-gnu": (linux, "deb"),
        "x86_64-pc-windows-msvc": (windows, "exe"),
        "aarch64-apple-darwin": (macos, "pkg"),
        "x86_64-apple-darwin": (macos, "pkg"),
    }[host]
    # Use Cargo's actual output path, including any target-directory overrides.
    messages = output("cargo", "build", "--release", "--locked", "-p", APP,
                      "--message-format=json-render-diagnostics")
    binary, = (
        Path(item["executable"])
        for item in map(json.loads, messages.splitlines())
        if item["reason"] == "compiler-artifact" and item["target"]["name"] == APP
        and item["executable"]
    )
    metadata = json.loads(output("cargo", "metadata", "--locked", "--format-version", "1",
                                 "--filter-platform", host))
    build = Path(metadata["target_directory"])
    if binary.parent not in (build / "release", build / host / "release"):
        raise SystemExit(f"Expected a native build for {host}, got {binary}")
    target = build / "installers" / f"{APP}-{VERSION}-{host}.{suffix}"
    target.parent.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        package(Path(temp), binary, metadata["packages"], target)
    print(target)


if __name__ == "__main__":
    main()
