# /// script
# requires-python = ">=3.11"
# ///
"""Checks that the release workflow ships the kernel's source wherever it ships the kernel.

The GPL-2.0 kernel goes out with its corresponding source beside it. The kernel is the one
dsa-kernel runs, which the installers and the packages carry (the `hosted-kernel-<name>`
artifacts), so in the workflow:
- every upload of a kernel artifact also carries its source, and
- every job that takes a kernel artifact and publishes to the release v<version> names that
  kernel's source, hosted-kernel-source.tar.gz or hosted-kernel-source-arm64.tar.gz, in that
  step, and
- no job names an artifact of the kernel the images held before (`guest-kernel`,
  `kernel-arm64`), so none goes out without its source unseen.

Usage: kernel_source_release.py [workflow]. Prints each problem and exits 1 if there is one.
"""

import re
import sys
from pathlib import Path

# The artifacts of the kernel the images held before the program carried it.
GONE = ("guest-kernel", "kernel-arm64")
# The artifacts of the kernel dsa-kernel runs, and the release asset of each one's source.
HOSTED = {
    "hosted-kernel-x86_64": "hosted-kernel-source.tar.gz",
    "hosted-kernel-arm64": "hosted-kernel-source-arm64.tar.gz",
}
DEFAULT = Path(__file__).resolve().parents[2] / ".github/workflows/release-image.yml"


def jobs(text: str) -> dict:
    """The workflow's jobs, by id, each as its own text."""
    body = text.split("\njobs:\n", 1)[1] if "\njobs:\n" in text else ""
    found = {}
    current = None
    for line in body.splitlines():
        # A comment is not a step: the one above a job (naming an artifact) would otherwise
        # count as the last step of the job before it.
        if line.lstrip().startswith("#"):
            continue
        m = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", line)
        if m:
            current = m.group(1)
            found[current] = []
        elif current:
            found[current].append(line)
    return {k: "\n".join(v) for k, v in found.items()}


def steps(job: str) -> list:
    return re.split(r"\n\s*- (?=uses:|name:)", job)


def names(step: str, artifact: str) -> bool:
    """Whether the step names the artifact itself, not one whose name holds it (hosted-kernel-arm64
    holds kernel-arm64)."""
    return re.search(rf"(?<![\w-]){re.escape(artifact)}(?![\w-])", step) is not None


def problems(text: str) -> list:
    out = []
    for name, job in jobs(text).items():
        out.extend(hosted_problems(name, job))
        for step in steps(job):
            out.extend(f"job {name}: names {kernel}, the kernel no image holds any more"
                       for kernel in GONE if names(step, kernel) and "name:" in step)
            if "upload-artifact" in step and re.search(r"(?<![\w-])name: hosted-kernel-", step) \
                    and "vmlinux" in step and not re.search(r"hosted-kernel-source|matrix\.source", step):
                out.append(f"job {name}: uploads the kernel without its source")
    return out


def hosted_problems(name: str, job: str) -> list:
    """A job that takes the kernel dsa-kernel runs and publishes to v<version> without its source."""
    out = []
    for artifact, asset in HOSTED.items():
        # The Windows x64 installer action takes hosted-kernel-x86_64 itself.
        takes = any((names(step, artifact) and "download-artifact" in step)
                    or (artifact == "hosted-kernel-x86_64" and "uses: ./.github/actions/windows-installer" in step)
                    for step in steps(job))
        if not takes:
            continue
        published = [step for step in steps(job)
                     if any(re.match(r'"?v\$', t) for t in re.findall(r"gh release (?:create|upload) (\S+)", step))
                     or "publish-kernel-source.sh --hosted" in step]
        if published and not any(asset in step for step in published):
            out.append(f"job {name}: publishes v<version> with {artifact} but not {asset}")
    return out


def main() -> int:
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT
    found = problems(path.read_text(encoding="utf-8"))
    for p in found:
        print(f"error: {p}", file=sys.stderr)
    if found:
        return 1
    print("ok    every release that ships the kernel ships its source")
    return 0


if __name__ == "__main__":
    sys.exit(main())
