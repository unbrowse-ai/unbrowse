#!/usr/bin/env python3
"""Zero-secret GitHub Actions OIDC client for Cloudflare R2 CI artifacts (unbrowse-ci-artifacts).

Replaces actions/upload-artifact and actions/download-artifact for inter-job handoff without hitting
GitHub's artifact storage quota. Uses only Python stdlib.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import glob
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

AUDIENCE = "unbrowse-ci-artifacts"
CHUNK_BYTES = 40 * 1024 * 1024  # 40 MiB (safely under Cloudflare Workers 100 MiB request limit)
UPLOAD_WORKERS = 4
DOWNLOAD_WORKERS = 4
RETRY_CODES = {429, 500, 502, 503, 504}
MAX_ATTEMPTS = 4


def oidc_token() -> str:
    url = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_URL", "").strip()
    tok = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "").strip()
    if not url or not tok:
        raise RuntimeError("ACTIONS_ID_TOKEN_REQUEST_URL/TOKEN missing (job needs `permissions: id-token: write`)")
    sep = "&" if "?" in url else "?"
    req = urllib.request.Request(
        f"{url}{sep}audience={urllib.parse.quote(AUDIENCE)}",
        headers={"Authorization": f"Bearer {tok}", "Accept": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        data = json.loads(resp.read())
    value = data.get("value")
    if not value:
        raise RuntimeError("OIDC token response had no value")
    return value


def base_url() -> str:
    url = os.environ.get("CI_ARTIFACTS_URL", "").strip().rstrip("/")
    if not url:
        raise RuntimeError("CI_ARTIFACTS_URL is not set")
    return url


def run_id() -> str:
    rid = os.environ.get("GITHUB_RUN_ID", "").strip()
    if not rid:
        raise RuntimeError("GITHUB_RUN_ID is not set")
    return rid


def request_json(method: str, url: str, token: str, body: bytes | None = None, content_type: str = "application/json") -> dict:
    headers = {"Authorization": f"Bearer {token}", "User-Agent": "unbrowse-ci-artifact/1"}
    if body is not None:
        headers["Content-Type"] = content_type
    for attempt in range(1, MAX_ATTEMPTS + 1):
        req = urllib.request.Request(url, data=body, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=300) as resp:
                raw = resp.read()
                return json.loads(raw) if raw else {}
        except urllib.error.HTTPError as e:
            detail = e.read().decode("utf-8", errors="replace")[:500]
            if e.code in RETRY_CODES and attempt < MAX_ATTEMPTS:
                delay = 2 ** attempt
                print(f"retrying {method} {url} after HTTP {e.code} (attempt {attempt}/{MAX_ATTEMPTS}, sleep {delay}s)", file=sys.stderr)
                time.sleep(delay)
                continue
            raise RuntimeError(f"HTTP {e.code} {method} {url}: {detail}") from e
        except (urllib.error.URLError, TimeoutError, OSError) as e:
            if attempt < MAX_ATTEMPTS:
                delay = 2 ** attempt
                print(f"retrying {method} {url} after {type(e).__name__}: {e} (attempt {attempt}/{MAX_ATTEMPTS}, sleep {delay}s)", file=sys.stderr)
                time.sleep(delay)
                continue
            raise RuntimeError(f"{method} {url} failed: {e}") from e
    raise RuntimeError(f"{method} {url} exhausted retries")


def pack_paths(patterns: list[str], archive_path: pathlib.Path) -> int:
    matched: list[pathlib.Path] = []
    for pat in patterns:
        pat = pat.strip()
        if not pat:
            continue
        p = pathlib.Path(pat)
        if p.exists():
            matched.append(p)
        else:
            for g in sorted(glob.glob(pat, recursive=True)):
                matched.append(pathlib.Path(g))
    if not matched:
        return 0
    count = 0
    files: list[tuple[pathlib.Path, str]] = []
    for item in matched:
        if item.is_dir():
            for child in sorted(item.rglob("*")):
                if child.is_file():
                    files.append((child, str(child.relative_to(item))))
        elif item.is_file():
            files.append((item, item.name))
    count = len(files)
    if count == 0:
        return 0
    pigz = shutil.which("pigz")
    if pigz and sum(p.stat().st_size for p, _ in files) >= 8 * 1024 * 1024:
        with archive_path.open("wb") as out_fh:
            proc = subprocess.Popen([pigz, "-1", "-c"], stdin=subprocess.PIPE, stdout=out_fh)
            assert proc.stdin is not None
            try:
                with tarfile.open(fileobj=proc.stdin, mode="w|") as tf:
                    for src, arcname in files:
                        tf.add(src, arcname=arcname)
            finally:
                proc.stdin.close()
                rc = proc.wait()
            if rc != 0:
                raise RuntimeError(f"pigz failed with exit code {rc}")
        return count
    with tarfile.open(archive_path, "w:gz", compresslevel=1) as tf:
        for src, arcname in files:
            tf.add(src, arcname=arcname)
    return count


def _upload_part(url_base: str, token: str, key: str, upload_id: str, part_num: int, chunk: bytes) -> dict:
    q = urllib.parse.urlencode({"key": key, "uploadId": upload_id, "partNumber": part_num})
    res = request_json(
        "PUT",
        f"{url_base}/v1/multipart/part?{q}",
        token,
        body=chunk,
        content_type="application/octet-stream",
    )
    return {"partNumber": res["partNumber"], "etag": res["etag"]}


def upload_file(url_base: str, token: str, key: str, path: pathlib.Path) -> None:
    size = path.stat().st_size
    if size <= CHUNK_BYTES:
        data = path.read_bytes()
        request_json(
            "PUT",
            f"{url_base}/v1/objects/{urllib.parse.quote(key, safe='/')}",
            token,
            body=data,
            content_type="application/octet-stream",
        )
        print(f"uploaded {key} ({size / 1048576:.2f} MiB, single)")
        return

    created = request_json(
        "POST",
        f"{url_base}/v1/multipart/create?key={urllib.parse.quote(key, safe='/')}",
        token,
        body=b"{}",
    )
    upload_id = created["uploadId"]
    chunks: list[tuple[int, bytes]] = []
    with path.open("rb") as fh:
        part_num = 1
        while True:
            chunk = fh.read(CHUNK_BYTES)
            if not chunk:
                break
            chunks.append((part_num, chunk))
            part_num += 1
    workers = min(UPLOAD_WORKERS, len(chunks))
    if workers <= 1:
        parts = [_upload_part(url_base, token, key, upload_id, n, c) for n, c in chunks]
    else:
        with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
            futs = [pool.submit(_upload_part, url_base, token, key, upload_id, n, c) for n, c in chunks]
            parts = sorted((f.result() for f in futs), key=lambda p: p["partNumber"])
    q = urllib.parse.urlencode({"key": key, "uploadId": upload_id})
    request_json(
        "POST",
        f"{url_base}/v1/multipart/complete?{q}",
        token,
        body=json.dumps({"parts": parts}).encode(),
    )
    print(f"uploaded {key} ({size / 1048576:.2f} MiB, {len(parts)} parts)")


def optional_oidc_token() -> str | None:
    url = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_URL", "").strip()
    tok = os.environ.get("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "").strip()
    if not url or not tok:
        return None
    return oidc_token()


def object_key(scope: str, name: str) -> str:
    if scope == "summary":
        return f"summary/{name}.tar.gz"
    return f"runs/{run_id()}/{name}.tar.gz"


def extract_archive(archive_path: pathlib.Path, dest: pathlib.Path) -> None:
    """Extract a downloaded artifact into dest, and nowhere else.

    A member's name is not enough to check as text: `../dest-evil/x` begins
    with dest's own path, and a symlink member pointing out of dest makes
    the member after it (`link/x`) write outside while its name stays
    inside. So every member, and every link's target, must land in dest.
    """
    root = dest.resolve()
    with tarfile.open(archive_path, "r:gz") as tf:
        for member in tf.getmembers():
            target = (root / member.name).resolve()
            if target != root and root not in target.parents:
                raise RuntimeError(f"unsafe tar path: {member.name}")
            if member.issym() or member.islnk():
                link = pathlib.Path(member.linkname)
                if link.is_absolute():
                    pointed = link.resolve()
                elif member.issym():
                    pointed = (target.parent / link).resolve()
                else:  # a hard link's target is named from the archive's root
                    pointed = (root / link).resolve()
                if pointed != root and root not in pointed.parents:
                    raise RuntimeError(f"unsafe tar link: {member.name} -> {member.linkname}")
            elif not (member.isfile() or member.isdir()):
                raise RuntimeError(f"unsafe tar member: {member.name}")
        tf.extractall(root)


def download_and_extract(url_base: str, token: str | None, key: str, dest: pathlib.Path) -> bool:
    headers = {"User-Agent": "unbrowse-ci-artifact/1"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    url = f"{url_base}/v1/objects/{urllib.parse.quote(key, safe='/')}"
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(suffix=".tar.gz", delete=False) as tmp:
        tmp_path = pathlib.Path(tmp.name)
    try:
        for attempt in range(1, MAX_ATTEMPTS + 1):
            req = urllib.request.Request(url, headers=headers)
            try:
                with urllib.request.urlopen(req, timeout=300) as resp, tmp_path.open("wb") as out:
                    while True:
                        buf = resp.read(1024 * 1024)
                        if not buf:
                            break
                        out.write(buf)
                break
            except urllib.error.HTTPError as e:
                if e.code == 404:
                    return False
                if e.code in RETRY_CODES and attempt < MAX_ATTEMPTS:
                    delay = 2 ** attempt
                    print(f"retrying GET {key} after HTTP {e.code} (attempt {attempt}/{MAX_ATTEMPTS}, sleep {delay}s)", file=sys.stderr)
                    time.sleep(delay)
                    continue
                raise
            except (urllib.error.URLError, TimeoutError, OSError) as e:
                if attempt < MAX_ATTEMPTS:
                    delay = 2 ** attempt
                    print(f"retrying GET {key} after {type(e).__name__}: {e} (attempt {attempt}/{MAX_ATTEMPTS}, sleep {delay}s)", file=sys.stderr)
                    time.sleep(delay)
                    continue
                raise
        extract_archive(tmp_path, dest)
        print(f"downloaded {key} -> {dest}")
        return True
    finally:
        tmp_path.unlink(missing_ok=True)


def cmd_put(args: argparse.Namespace) -> int:
    patterns = []
    for p in args.path:
        patterns.extend(p.splitlines())
    with tempfile.NamedTemporaryFile(suffix=".tar.gz", delete=False) as tmp:
        tmp_path = pathlib.Path(tmp.name)
    try:
        count = pack_paths(patterns, tmp_path)
        if count == 0:
            if args.if_no_files_found == "ignore":
                print(f"no files matched for {args.name}; ignoring")
                return 0
            print(f"::error::no files matched for {args.name}: {patterns}", file=sys.stderr)
            return 1
        token = oidc_token()
        key = object_key(args.scope, args.name)
        upload_file(base_url(), token, key, tmp_path)
        return 0
    finally:
        tmp_path.unlink(missing_ok=True)


def cmd_get(args: argparse.Namespace) -> int:
    token = optional_oidc_token() if args.scope == "summary" else oidc_token()
    key = object_key(args.scope, args.name)
    ok = download_and_extract(base_url(), token, key, pathlib.Path(args.path))
    if not ok:
        if args.optional:
            print(f"artifact {key} not found; continuing")
            return 0
        print(f"::error::artifact {key} not found", file=sys.stderr)
        return 1
    return 0


def cmd_get_prefix(args: argparse.Namespace) -> int:
    token = oidc_token()
    prefix = f"runs/{run_id()}/{args.prefix}"
    url_base = base_url()
    listed = request_json(
        "GET",
        f"{url_base}/v1/list?prefix={urllib.parse.quote(prefix, safe='/')}",
        token,
    )
    keys = [o["key"] for o in listed.get("keys") or []]
    if not keys:
        if args.optional:
            print(f"no artifacts matched prefix {prefix}; continuing")
            return 0
        print(f"::error::no artifacts matched prefix {prefix}", file=sys.stderr)
        return 1
    dest = pathlib.Path(args.path)
    tasks: list[tuple[str, pathlib.Path]] = []
    for k in keys:
        target = dest
        if args.per_artifact_dir:
            name = pathlib.Path(k).name
            if name.endswith(".tar.gz"):
                name = name[:-7]
            target = dest / name
        tasks.append((k, target))
    workers = min(DOWNLOAD_WORKERS, len(tasks))
    if workers <= 1:
        for k, target in tasks:
            download_and_extract(url_base, token, k, target)
    else:
        with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
            futs = [pool.submit(download_and_extract, url_base, token, k, target) for k, target in tasks]
            for f in futs:
                f.result()
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_put = sub.add_parser("put")
    p_put.add_argument("--name", required=True)
    p_put.add_argument("--path", action="append", required=True)
    p_put.add_argument("--scope", default="run", choices=["run", "summary"])
    p_put.add_argument("--if-no-files-found", default="error", choices=["error", "ignore"])
    p_put.set_defaults(fn=cmd_put)

    p_get = sub.add_parser("get")
    p_get.add_argument("--name", required=True)
    p_get.add_argument("--path", required=True)
    p_get.add_argument("--scope", default="run", choices=["run", "summary"])
    p_get.add_argument("--optional", action="store_true")
    p_get.set_defaults(fn=cmd_get)

    p_gp = sub.add_parser("get-prefix")
    p_gp.add_argument("--prefix", required=True)
    p_gp.add_argument("--path", required=True)
    p_gp.add_argument("--optional", action="store_true")
    p_gp.add_argument("--per-artifact-dir", action="store_true")
    p_gp.set_defaults(fn=cmd_get_prefix)

    args = ap.parse_args()
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
