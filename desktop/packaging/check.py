"""Install, run and remove the native package on a disposable GitHub runner."""
from contextlib import contextmanager
import os
import plistlib
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from build import APP, BUNDLE, DESKTOP, VERSION

REPORT = DESKTOP / "target" / "installer-check"
FIXTURE = "= Adoctra\n\n== Preview\n\nPackage *smoke test*.\n"


def run(*args, **kwargs):
    print("+", *args, flush=True)
    subprocess.run(args, check=True, timeout=180, **kwargs)


def absent(*paths):
    for path in paths:
        if path.exists() or path.is_symlink():
            raise RuntimeError(f"Unexpected installation at {path}")


@contextmanager
def linux(package):
    binary = Path("/usr/bin") / APP
    docs = Path("/usr/share/doc") / APP
    icon = Path("/usr/share/icons/hicolor/scalable/apps") / f"{APP}.svg"
    mime = Path("/usr/share/mime/packages") / f"{APP}.xml"
    entry = Path("/usr/share/applications") / f"{APP}.desktop"
    absent(binary, docs, entry, icon, mime)
    run("sudo", "apt-get", "install", "-y", package)
    try:
        if "Exec=adoctra-desktop -- %F" not in entry.read_text():
            raise RuntimeError("Missing desktop launcher")
        run("desktop-file-validate", entry)
        if f"Icon={APP}" not in entry.read_text() or not icon.is_file() or not mime.is_file():
            raise RuntimeError("Missing icon or MIME declaration")
        handlers = subprocess.check_output(["gio", "mime", "text/asciidoc"], text=True)
        if entry.name not in handlers:
            raise RuntimeError(f"Missing AsciiDoc association: {handlers}")
        yield binary, docs
    finally:
        run("sudo", "apt-get", "purge", "-y", APP)
        absent(binary, docs, entry, icon, mime)


@contextmanager
def macos(package):
    app = Path("/Applications/Adoctra.app")
    contents = app / "Contents"
    absent(app)
    receipt = ("pkgutil", "--pkg-info", BUNDLE)
    if subprocess.run(receipt).returncode == 0:
        raise RuntimeError("Existing Adoctra receipt")
    run("sudo", "installer", "-pkg", package, "-target", "/")
    try:
        run(*receipt)
        run("codesign", "--verify", "--deep", "--strict", "--verbose=2", app)
        info = plistlib.loads((contents / "Info.plist").read_bytes())
        if not (contents / "Resources" / info["CFBundleIconFile"]).is_file():
            raise RuntimeError("Missing application icon")
        types = info["CFBundleDocumentTypes"][0]["LSItemContentTypes"]
        if not any(t["UTTypeIdentifier"] in types and
                   "adoc" in t["UTTypeTagSpecification"]["public.filename-extension"]
                   for t in info["UTImportedTypeDeclarations"]):
            raise RuntimeError("No handler declared for .adoc")
        yield contents / "MacOS" / APP, contents / "Resources/licenses"
    finally:
        run("sudo", "rm", "-rf", app)
        run("sudo", "pkgutil", "--forget", BUNDLE)
        absent(app)
        if subprocess.run(receipt).returncode == 0:
            raise RuntimeError("Receipt still present")


def registry_value(key, name=""):
    import winreg
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software\\Classes\\" + key) as handle:
            return winreg.QueryValueEx(handle, name)[0]
    except FileNotFoundError:
        return None


@contextmanager
def windows(package):
    app = Path(os.environ["LOCALAPPDATA"]) / "Programs/Adoctra"
    shortcut = Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/Adoctra.lnk"
    progid = "Adoctra.AsciiDoc"
    handlers = r".adoc\OpenWithProgids"
    default = registry_value(".adoc")
    absent(app, shortcut)
    flags = ("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART")
    run(package, *flags, f"/LOG={REPORT / 'install.log'}")
    try:
        if not shortcut.is_file():
            raise RuntimeError("Missing Start menu shortcut")
        binary = app / f"{APP}.exe"
        if registry_value(handlers, progid) is None or registry_value(".adoc") != default:
            raise RuntimeError("Missing Open With registration or changed default")
        if registry_value(progid + r"\shell\open\command") != f'"{binary}" -- "%1"':
            raise RuntimeError("Incorrect file open command")
        if registry_value(progid + r"\DefaultIcon") != f'"{binary}",0':
            raise RuntimeError("Incorrect document icon")
        yield binary, app / "licenses"
    finally:
        run(app / "unins000.exe", *flags, f"/LOG={REPORT / 'uninstall.log'}")
        absent(app / f"{APP}.exe", app / "licenses", shortcut)
        if registry_value(handlers, progid) is not None or registry_value(progid) is not None:
            raise RuntimeError("Uninstaller left file associations behind")


def launch(binary, docs):
    for name in ("OFL-Inter.txt", "OFL-JetBrainsMono.txt", "OFL-SourceSerif4.txt",
                 "OFL-STIXTwoMath.txt", "MPL-2.0.txt", "webpki-roots-CDLA-Permissive-2.0.txt"):
        if not (docs / name).stat().st_size:
            raise RuntimeError(f"Empty {name}")
    if "crates/stylo/" not in (docs / "THIRD-PARTY.txt").read_text("utf-8"):
        raise RuntimeError("Missing Stylo source notice")
    REPORT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        (work / "package-smoke.adoc").write_bytes(FIXTURE.encode())
        prefix = []
        if sys.platform == "linux":
            prefix = ["xvfb-run", "-a", "env", "-u", "WAYLAND_DISPLAY", "-u", "WAYLAND_SOCKET"]
        command = [*prefix, binary, "--package-smoke-test"]
        if sys.platform == "darwin":
            # Use LaunchServices so a missing Finder event fails the check.
            command = ["open", "-n", "-W", "-a", binary.parents[2],
                       "--stderr", REPORT / "app.log", work / "package-smoke.adoc",
                       "--args", "--package-smoke-test"]
        screenshot = REPORT / "window.png"
        screenshot.unlink(missing_ok=True)
        try:
            with (REPORT / "editor.log").open("wb") as log:
                run(*command, cwd=work,
                    stdout=log, stderr=subprocess.STDOUT)
        except subprocess.SubprocessError:
            print((REPORT / "editor.log").read_text("utf-8", errors="replace")[-4096:], file=sys.stderr)
            raise
        finally:
            if (work / "window.png").is_file():
                shutil.copyfile(work / "window.png", screenshot)
        image = screenshot.read_bytes()
        if not image.startswith(b"\x89PNG\r\n\x1a\n") or b"IEND" not in image[-12:]:
            raise RuntimeError("Incomplete window screenshot")


if __name__ == "__main__":
    if sys.argv[1:] == ["--extract-deb"]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            package, = (DESKTOP / "target/installers").glob(f"{APP}-{VERSION}-*.deb")
            run("dpkg-deb", "--extract", package, root)
            launch(root / "usr/bin" / APP, root / "usr/share/doc" / APP)
        sys.exit(0)
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        sys.exit("Install/remove checks require a disposable GitHub-hosted runner")
    install, suffix = {"linux": (linux, "deb"), "darwin": (macos, "pkg"),
                       "win32": (windows, "exe")}[sys.platform]
    REPORT.mkdir(parents=True, exist_ok=True)
    package, = (DESKTOP / "target/installers").glob(f"{APP}-{VERSION}-*.{suffix}")
    with install(package) as (binary, docs):
        launch(binary, docs)
    print("Installation, document rendering and removal passed.")
