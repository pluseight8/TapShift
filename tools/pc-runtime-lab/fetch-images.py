#!/usr/bin/env python3
"""Download and verify the pinned images used by the PC runtime lab."""

import argparse
import hashlib
from http.client import HTTPException
from pathlib import Path
import sys
import tempfile
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

from run import SOURCES


FEDORA_IMAGE = '/pub/fedora/linux/releases/45/Cloud/x86_64/images/Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2'
WAYDROID_IMAGES = {
    'system.zip': 'system/lineage/waydroid_x86_64/lineage-20.0-20260927-VANILLA-waydroid_x86_64-system.zip',
    'vendor.zip': 'vendor/waydroid_x86_64/lineage-20.0-20261022-MAINLINE-waydroid_x86_64-vendor.zip',
}
IMAGE_URLS = {
    'fedora45.qcow2': (
        f'https://download.fedoraproject.org{FEDORA_IMAGE}',
        f'https://dl.fedoraproject.org{FEDORA_IMAGE}',
    ),
    **{
        name: (
            f'https://downloads.sourceforge.net/project/waydroid/images/{path}',
            f'https://sourceforge.net/projects/waydroid/files/images/{path}/download',
        )
        for name, path in WAYDROID_IMAGES.items()
    },
}


class HTTPSRedirectHandler(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if urlsplit(newurl).scheme != 'https':
            raise ValueError(f'HTTPS is required for image downloads: {newurl}')
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def fetch_image(opener, path, digest, urls):
    if path.is_file():
        with path.open('rb') as cached:
            if hashlib.file_digest(cached, 'sha256').hexdigest() == digest:
                print(f'{path.name}: verified cached copy', flush=True)
                return
        print(f'{path.name}: invalid cached SHA-256; downloading a replacement', flush=True)

    with tempfile.TemporaryDirectory(prefix='.download-', dir=path.parent) as temp:
        partial = Path(temp) / path.name
        for url in urls:
            print(f'{path.name}: downloading {url}', flush=True)
            request = Request(url, headers={'User-Agent': 'TapShift runtime lab image fetcher'})
            checksum = hashlib.sha256()
            try:
                with opener.open(request, timeout=60) as response, partial.open('wb') as output:
                    if response.status != 200:
                        raise ValueError(f'expected HTTP 200, got {response.status}')
                    while chunk := response.read(1024 * 1024):
                        output.write(chunk)
                        checksum.update(chunk)
                if checksum.hexdigest() != digest:
                    raise ValueError('SHA-256 check failed')
            except (OSError, HTTPException, ValueError) as error:
                print(f'{path.name}: {error}', file=sys.stderr, flush=True)
                continue
            partial.replace(path)
            print(f'{path.name}: verified SHA-256', flush=True)
            return
    raise RuntimeError(f'could not download a verified copy of {path.name}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--images', type=Path, required=True, help='cache directory shared with run.py')
    args = parser.parse_args()
    args.images.mkdir(parents=True, exist_ok=True)
    opener = build_opener(HTTPSRedirectHandler())
    for name, digest in SOURCES.items():
        fetch_image(opener, args.images / name, digest, IMAGE_URLS[name])


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError) as error:
        print(f'PC runtime lab image download failed: {error}', file=sys.stderr)
        sys.exit(1)
