#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Runs the job of gitlab.yml in its container, with the download from
tools/package.sh, as the version of this commit is not released yet."""

import hashlib
import http.server
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading

import yaml

ROOT = pathlib.Path(__file__).resolve().parent.parent
ENGINE = shutil.which("podman") or "docker"


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def run(job, project, address, **variables):
    """Does what GitLab does: joins the commands and stops at the first error."""
    variables = {**job["variables"], "CROSSBIN_DOWNLOADS": address, **variables}
    command = [ENGINE, "run", "--rm", "--network", "host", "--workdir", "/project"]
    command += ["--volume", f"{project}:/project"]
    for name, value in variables.items():
        command += ["--env", f"{name}={value}"]
    script = "\n".join(["set -eo pipefail", *job["before_script"], *job["script"]])
    result = subprocess.run(
        [*command, f"docker.io/library/{job['image']}", "sh", "-c", script],
        capture_output=True,
        text=True,
    )
    return result.returncode, result.stdout + result.stderr


def expect(result, code, text):
    if result[0] != code or text not in result[1]:
        sys.exit(f"expected {code} and {text!r}, got {result[0]} and\n{result[1]}")
    print(f"ok: {code}, {text}")


def main():
    job = yaml.safe_load((ROOT / "ci/gitlab.yml").read_text())[".crossbin-check"]
    version = job["variables"]["CROSSBIN_VERSION"]
    with tempfile.TemporaryDirectory() as directory:
        project = pathlib.Path(directory, "project")
        release = pathlib.Path(directory, f"downloads/v{version}")
        (project / "dist").mkdir(parents=True)
        release.mkdir(parents=True)
        sums = ""
        for file in (ROOT / "target/downloads").glob("crossbin-*.tar.gz"):
            shutil.copy(file, release)
            sums += f"{hashlib.sha256(file.read_bytes()).hexdigest()}  {file.name}\n"
        (release / "SHA256SUMS").write_text(sums)

        # A program that needs a library of MinGW.
        (project / "one.c").write_text("void one(void) {}")
        (project / "app.c").write_text("void one(void); int main(void) { one(); }")
        gcc = "x86_64-w64-mingw32-gcc"
        dll = "libstdc++-6.dll"
        subprocess.run([gcc, "-shared", "one.c", "-o", dll], cwd=project, check=True)
        subprocess.run([gcc, "app.c", dll, "-o", "dist/app.exe"], cwd=project, check=True)

        def handler(*args):
            return Quiet(*args, directory=release.parent)

        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            address = f"http://127.0.0.1:{server.server_port}"
            expect(run(job, project, address), 1, "(win-mingw-runtime)")
            report = json.loads((project / "gl-code-quality-report.json").read_text())
            assert report[0]["check_name"] == "win-mingw-runtime", report
            assert report[0]["location"]["path"] == "dist/app.exe", report
            options = "--ignore win-mingw-runtime --min-windows 10.0.19045"
            result = run(job, project, address, CROSSBIN_OPTIONS=options)
            expect(result, 0, "no problems found")
            # A changed download must not run.
            (release / "SHA256SUMS").write_text(sums.replace(sums[:8], "00000000"))
            expect(run(job, project, address), 1, "FAILED")
            server.shutdown()


main()
