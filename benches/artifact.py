"""Update one benchmark suite without replacing the other suites' measurements."""

import fcntl
import json
import os
import sys
import tempfile
from pathlib import Path


def update_artifact(output, update):
    output.parent.mkdir(parents=True, exist_ok=True)
    # Lock the directory so the lock survives replacement of the artifact.
    directory = os.open(output.parent, os.O_RDONLY)
    try:
        fcntl.flock(directory, fcntl.LOCK_EX)
        artifact = (
            json.loads(output.read_text()) if output.exists() else {"schema_version": 2}
        )
        update(artifact)
        with tempfile.NamedTemporaryFile(
            mode="w", dir=output.parent, delete=False
        ) as temporary:
            path = Path(temporary.name)
            try:
                json.dump(artifact, temporary, indent=2)
                temporary.write("\n")
                temporary.close()
                path.replace(output)
            finally:
                path.unlink(missing_ok=True)
    finally:
        os.close(directory)


def write_cli(output, payload):
    def update(artifact):
        shared_meta = artifact.pop("meta", None)
        sections = {section["id"]: section for section in artifact.get("sections", [])}
        for section in sections.values():
            if shared_meta is not None:
                section.setdefault("meta", shared_meta)
        for section in payload["sections"]:
            sections[section["id"]] = {**section, "meta": payload["meta"]}
        artifact["sections"] = list(sections.values())

    update_artifact(output, update)


if __name__ == "__main__":
    write_cli(Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text()))
