#!/usr/bin/env python3
"""Complete the pinned Guesthouse source snapshot for the virtio_x86_64 target."""

import argparse
import hashlib
from pathlib import Path
import sys
import xml.etree.ElementTree as ET


GUESTHOUSE_SHA256 = "8e7acab04d1236781208cb46fab17edfc961a75275acf99b41cf783c4e9e506c"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path, help="Published Guesthouse manifest")
    args = parser.parse_args()
    published = args.manifest.read_bytes()
    if hashlib.sha256(published).hexdigest() != GUESTHOUSE_SHA256:
        parser.exit(1, "The Guesthouse source manifest failed its SHA-256 check.\n")

    manifest = ET.fromstring(published)
    additions = ET.parse(Path(__file__).with_name("virtio-source-projects.xml"))
    paths = {project.get("path", project.get("name")) for project in manifest.findall("project")}
    for project in additions.getroot():
        path = project.attrib["path"]
        if path in paths:
            parser.exit(1, f"Duplicate project path: {path}\n")
        paths.add(path)
        manifest.append(project)

    # The published manifest assumes it is served by GitHub. The completed
    # manifest can be used from a local Git repository.
    manifest.find("remote[@name='github']").set("fetch", "https://github.com/")
    ET.indent(manifest, space="  ")
    ET.ElementTree(manifest).write(sys.stdout.buffer, encoding="UTF-8", xml_declaration=True)
    sys.stdout.buffer.write(b"\n")


if __name__ == "__main__":
    main()
