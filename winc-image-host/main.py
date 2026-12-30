"""Upload a clipboard image to GitHub and insert the remote Markdown link."""

from __future__ import annotations

import base64
import json
import os
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from collections import deque
from datetime import datetime, timezone

PLUGIN_ID = "local.image-host"
ACTION = "upload-clipboard"
DEFAULTS = {
    "owner": "xee2211",
    "repo": "images",
    "branch": "Picture",
    "pathPrefix": "img/doc",
    "urlStyle": "jsdelivr",
}
MAX_IMAGE_BYTES = 20 * 1024 * 1024
UPLOAD_TIMEOUT = 25
EDIT_BUDGET = 28
IMAGE_EXTS = {".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".tif", ".tiff"}

STRINGS = {
    "zh-CN": {
        "busy": "正在上传上一张图片，请稍后再试。",
        "no_editor": "请先打开一个 Markdown 文档。",
        "no_file_access": "插件没有读取当前文档的权限。请在插件设置中允许访问工作区以外的文件。",
        "editor_failed": "无法读取当前文档：",
        "not_markdown": "请在 Markdown 文档中上传图片。",
        "readonly": "当前文档是只读的，无法插入图片链接。",
        "no_image": "剪贴板里没有图片。请先截图或复制一张图片。",
        "too_large": "图片超过 20 MiB，未上传。",
        "missing_owner": "请先在插件设置中填写 GitHub 用户或组织。",
        "missing_repo": "请先在插件设置中填写仓库名。",
        "missing_token": "请先在插件设置中填写 GitHub Token。",
        "uploading": "正在上传图片…",
        "uploaded": "已插入图片链接。",
        "timeout": "上传超时，文档未修改。请检查网络后重试。",
        "edit_expired": "图片已上传，但插入链接超时。请把下面的地址贴进文档：",
        "edit_failed": "图片已上传，但插入链接失败。请把下面的地址贴进文档：",
        "bad_token": "GitHub Token 无效或没有写入权限。",
        "not_found": "找不到仓库或分支。请检查用户名、仓库名和分支。",
        "github_error": "GitHub 上传失败：",
        "clipboard_error": "无法读取剪贴板图片。",
    },
    "en-US": {
        "busy": "Another image is still uploading. Try again in a moment.",
        "no_editor": "Open a Markdown document first.",
        "no_file_access": "The plugin cannot read the current document. Allow access to files outside the workspace in the plugin settings.",
        "editor_failed": "Could not read the current document: ",
        "not_markdown": "Upload images from a Markdown document.",
        "readonly": "This document is read-only, so the image link was not inserted.",
        "no_image": "The clipboard does not contain an image. Copy a screenshot or image first.",
        "too_large": "The image is larger than 20 MiB and was not uploaded.",
        "missing_owner": "Set the GitHub owner in the plugin settings first.",
        "missing_repo": "Set the repository name in the plugin settings first.",
        "missing_token": "Set the GitHub token in the plugin settings first.",
        "uploading": "Uploading image…",
        "uploaded": "Inserted the image link.",
        "timeout": "The upload timed out and the document was not changed.",
        "edit_expired": "The image was uploaded, but inserting the link timed out. Paste this URL:",
        "edit_failed": "The image was uploaded, but the link could not be inserted. Paste this URL:",
        "bad_token": "The GitHub token is invalid or cannot write to the repository.",
        "not_found": "The repository or branch was not found. Check the owner, repository and branch.",
        "github_error": "GitHub upload failed: ",
        "clipboard_error": "Could not read an image from the clipboard.",
    },
}

state = {
    "settings": {},
    "locale": "zh-CN",
    "busy": False,
}
backlog = deque()
next_id = 0


def log(message):
    sys.stderr.write(message + "\n")
    sys.stderr.flush()


def t(key):
    table = STRINGS.get(state["locale"]) or STRINGS["en-US"]
    return table.get(key) or STRINGS["en-US"][key]


def read_message():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        name, _, value = line.partition(b":")
        if name.lower() == b"content-length":
            length = int(value)
    if length is None:
        return None
    return json.loads(sys.stdin.buffer.read(length))


def send(payload):
    payload = dict(payload)
    payload["jsonrpc"] = "2.0"
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def notify(message, error=False):
    params = {"message": message[:500]}
    if error:
        params["level"] = "error"
    send({"method": "winc/notify", "params": params})


def request(method, params, timeout=10):
    global next_id
    next_id += 1
    req_id = next_id
    send({"id": req_id, "method": method, "params": params})
    deadline = time.time() + timeout
    deferred = deque()
    try:
        while True:
            if time.time() > deadline:
                return None, {"code": -32007, "message": "timeout"}
            message = read_message()
            if message is None:
                sys.exit(0)
            if "method" not in message and message.get("id") == req_id:
                return message.get("result"), message.get("error")
            deferred.append(message)
    finally:
        backlog.extend(deferred)


def setting(key, default=""):
    fallback = DEFAULTS.get(key, default)
    value = state["settings"].get(key, fallback)
    if value is None:
        return fallback
    text = str(value).strip()
    return text or fallback


def is_markdown(editor):
    language = (editor.get("language") or "").lower()
    if language in {"markdown", "md", "mdx"}:
        return True
    path = editor.get("path") or ""
    name = editor.get("name") or ""
    lowered = (path or name).lower()
    return lowered.endswith(".md") or lowered.endswith(".markdown")


def detect_image(data):
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        return "png", "image/png"
    if data.startswith(b"\xff\xd8\xff"):
        return "jpg", "image/jpeg"
    if data.startswith(b"GIF87a") or data.startswith(b"GIF89a"):
        return "gif", "image/gif"
    if len(data) >= 12 and data.startswith(b"RIFF") and data[8:12] == b"WEBP":
        return "webp", "image/webp"
    if data.startswith(b"BM"):
        return "bmp", "image/bmp"
    if data.startswith(b"II*\x00") or data.startswith(b"MM\x00*"):
        return "tiff", "image/tiff"
    return None, None


def run_osascript(script, args=None, timeout=8):
    cmd = ["osascript", "-l", "JavaScript", "-e", script]
    if args:
        cmd.append("--")
        cmd.extend(args)
    result = subprocess.run(
        cmd,
        capture_output=True,
        timeout=timeout,
        check=False,
    )
    if result.returncode != 0:
        err = result.stderr.decode("utf-8", "replace").strip()
        raise RuntimeError(err or "osascript failed")
    return result.stdout.decode("utf-8", "replace").strip()


CLIPBOARD_JS = r"""
function run(argv) {
  ObjC.import('AppKit');
  ObjC.import('Foundation');
  const outPath = argv[0];
  const pb = $.NSPasteboard.generalPasteboard;
  const files = [];

  function addPath(value) {
    if (!value) return;
    let text = ObjC.unwrap(value);
    if (!text) return;
    if (text.indexOf('file://') === 0) {
      text = $.NSURL.URLWithString(text).path.js;
    }
    if (text && files.indexOf(text) < 0) files.push(text);
  }

  const fileUrl = pb.stringForType('public.file-url');
  if (fileUrl) addPath(fileUrl);

  const names = pb.propertyListForType('NSFilenamesPboardType');
  if (names) {
    const list = ObjC.deepUnwrap(names);
    if (Array.isArray(list)) {
      for (let i = 0; i < list.length; i++) addPath(list[i]);
    }
  }

  let data = pb.dataForType($.NSPasteboardTypePNG);
  let kind = 'png';
  if (!data || data.length === 0) {
    data = pb.dataForType($.NSPasteboardTypeTIFF);
    kind = 'tiff';
  }
  if (data && data.length > 0) {
    data.writeToFileAtomically($(outPath), true);
    return JSON.stringify({ kind: kind, path: outPath, files: files });
  }
  return JSON.stringify({ kind: 'none', path: '', files: files });
}
"""


def convert_to_png(src_path, dst_path):
    result = subprocess.run(
        ["sips", "-s", "format", "png", src_path, "--out", dst_path],
        capture_output=True,
        timeout=10,
        check=False,
    )
    if result.returncode != 0 or not os.path.isfile(dst_path):
        raise RuntimeError("sips conversion failed")


def read_file_bytes(path):
    with open(path, "rb") as handle:
        return handle.read()


def first_image_file(paths):
    for path in paths:
        if not path or not os.path.isfile(path):
            continue
        ext = os.path.splitext(path)[1].lower()
        if ext in IMAGE_EXTS:
            return path
        data = read_file_bytes(path)[:16]
        kind, _ = detect_image(data)
        if kind:
            return path
    return None


def read_clipboard_image():
    tmp_dir = tempfile.mkdtemp(prefix="winc-image-host-")
    raw_path = os.path.join(tmp_dir, "clipboard.bin")
    png_path = os.path.join(tmp_dir, "clipboard.png")
    try:
        raw = run_osascript(CLIPBOARD_JS, [raw_path])
        info = json.loads(raw or "{}")
    except Exception as exc:
        log("clipboard read failed: %s" % exc)
        raise RuntimeError(t("clipboard_error")) from exc

    file_path = first_image_file(info.get("files") or [])
    if file_path:
        data = read_file_bytes(file_path)
        ext, mime = detect_image(data)
        if ext == "tiff" or ext == "bmp" or not ext:
            convert_to_png(file_path, png_path)
            data = read_file_bytes(png_path)
            ext, mime = "png", "image/png"
        return data, ext, mime, os.path.splitext(os.path.basename(file_path))[0]

    clip_path = info.get("path") or ""
    if info.get("kind") in {"png", "tiff"} and clip_path and os.path.isfile(clip_path):
        data = read_file_bytes(clip_path)
        ext, mime = detect_image(data)
        if ext == "tiff" or info.get("kind") == "tiff":
            convert_to_png(clip_path, png_path)
            data = read_file_bytes(png_path)
            ext, mime = "png", "image/png"
        if not ext:
            raise RuntimeError(t("no_image"))
        return data, ext, mime, "image"

    raise RuntimeError(t("no_image"))


def clean_prefix(prefix):
    parts = []
    for part in prefix.replace("\\", "/").split("/"):
        part = part.strip()
        if not part or part in {".", ".."}:
            continue
        parts.append(part)
    return "/".join(parts)


def github_path(prefix, filename):
    now = datetime.now(timezone.utc)
    stamp = now.strftime("%Y%m%d-%H%M%S")
    unique = "%s-%s" % (stamp, os.urandom(3).hex())
    name = "%s.%s" % (unique, filename)
    folder = clean_prefix(prefix)
    dated = "%04d/%02d/%s" % (now.year, now.month, name)
    return "/".join(part for part in (folder, dated) if part)


def public_url(style, owner, repo, branch, path):
    quoted = "/".join(urllib.parse.quote(part, safe="") for part in path.split("/"))
    owner_q = urllib.parse.quote(owner, safe="")
    repo_q = urllib.parse.quote(repo, safe="")
    branch_q = urllib.parse.quote(branch, safe="")
    if style == "raw":
        return "https://raw.githubusercontent.com/%s/%s/%s/%s" % (
            owner_q,
            repo_q,
            branch_q,
            quoted,
        )
    return "https://cdn.jsdelivr.net/gh/%s/%s@%s/%s" % (
        owner_q,
        repo_q,
        branch_q,
        quoted,
    )


def ssl_context():
    context = ssl.create_default_context()
    for cafile in ("/etc/ssl/cert.pem", "/private/etc/ssl/cert.pem"):
        if os.path.isfile(cafile):
            context.load_verify_locations(cafile=cafile)
            break
    return context


def upload_github(token, owner, repo, branch, path, data, mime):
    url = "https://api.github.com/repos/%s/%s/contents/%s" % (
        urllib.parse.quote(owner, safe=""),
        urllib.parse.quote(repo, safe=""),
        urllib.parse.quote(path, safe="/"),
    )
    payload = {
        "message": "Upload image %s" % os.path.basename(path),
        "content": base64.b64encode(data).decode("ascii"),
        "branch": branch,
    }
    body = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(url, data=body, method="PUT")
    req.add_header("Authorization", "Bearer %s" % token)
    req.add_header("Accept", "application/vnd.github+json")
    req.add_header("X-GitHub-Api-Version", "2022-11-28")
    req.add_header("User-Agent", "winc-local-image-host")
    req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=UPLOAD_TIMEOUT, context=ssl_context()) as resp:
            raw = resp.read().decode("utf-8", "replace")
            return json.loads(raw) if raw else {}
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", "replace")
        message = detail
        try:
            parsed = json.loads(detail)
            message = parsed.get("message") or detail
        except json.JSONDecodeError:
            pass
        if exc.code in {401, 403}:
            raise RuntimeError(t("bad_token")) from exc
        if exc.code == 404:
            raise RuntimeError(t("not_found")) from exc
        raise RuntimeError(t("github_error") + message) from exc
    except urllib.error.URLError as exc:
        raise RuntimeError(t("github_error") + str(exc.reason)) from exc
    except TimeoutError as exc:
        raise RuntimeError(t("timeout")) from exc


def get_secret_token():
    result, error = request("winc/getSecret", {"key": "token"}, timeout=8)
    if error:
        raise RuntimeError(t("missing_token"))
    value = (result or {}).get("value")
    if not value:
        raise RuntimeError(t("missing_token"))
    return str(value).strip()


def current_editor():
    editor, error = request("winc/getEditor", {"text": False}, timeout=8)
    if error:
        log("getEditor failed: %s" % error)
        if error.get("code") == -32010:
            raise RuntimeError(t("no_file_access"))
        message = error.get("message") or ""
        raise RuntimeError(t("editor_failed") + message)
    if not editor:
        raise RuntimeError(t("no_editor"))
    return editor


def insert_markdown(editor, markdown):
    selections = editor.get("selections") or []
    if selections:
        start = selections[0].get("start") or {"line": 1, "column": 1}
        end = selections[0].get("end") or start
    else:
        start = {"line": 1, "column": 1}
        end = start
    result, error = request(
        "winc/applyEdit",
        {
            "document": editor["document"],
            "revision": editor["revision"],
            "edits": [{"start": start, "end": end, "text": markdown}],
        },
        timeout=8,
    )
    return result, error


def upload_clipboard():
    if state["busy"]:
        notify(t("busy"), error=True)
        return
    state["busy"] = True
    started = time.time()
    try:
        editor = current_editor()
        if editor.get("readOnly"):
            notify(t("readonly"), error=True)
            return
        if not is_markdown(editor):
            notify(t("not_markdown"), error=True)
            return

        owner = setting("owner")
        repo = setting("repo")
        branch = setting("branch")
        prefix = setting("pathPrefix")
        style = setting("urlStyle")

        token = get_secret_token()
        data, ext, mime, alt = read_clipboard_image()
        if len(data) > MAX_IMAGE_BYTES:
            notify(t("too_large"), error=True)
            return

        notify(t("uploading"))
        path = github_path(prefix, ext)
        upload_github(token, owner, repo, branch, path, data, mime)
        url = public_url(style, owner, repo, branch, path)
        markdown = "![%s](%s)" % (alt or "image", url)

        if time.time() - started > EDIT_BUDGET:
            notify("%s %s" % (t("edit_expired"), url), error=True)
            return

        # Re-read the editor so the revision matches the current document.
        try:
            latest = current_editor()
        except RuntimeError:
            notify("%s %s" % (t("edit_failed"), url), error=True)
            return
        _, edit_error = insert_markdown(latest, markdown)
        if edit_error:
            code = edit_error.get("code")
            key = "edit_expired" if code == -32004 else "edit_failed"
            notify("%s %s" % (t(key), url), error=True)
            return
        notify(t("uploaded"))
    except RuntimeError as exc:
        notify(str(exc), error=True)
    except Exception as exc:
        log("upload failed: %s" % exc)
        notify(str(exc), error=True)
    finally:
        state["busy"] = False


def handle(message):
    method = message.get("method")
    params = message.get("params") or {}
    if method in ("winc/initialize", "winc/settingsChanged"):
        if method == "winc/initialize":
            locale = params.get("locale") or "zh-CN"
            state["locale"] = "zh-CN" if str(locale).startswith("zh") else "en-US"
        state["settings"] = params.get("settings") or {}
    elif method == "winc/action" and params.get("action") == ACTION:
        upload_clipboard()
    elif method == "winc/exit":
        sys.exit(0)
    elif message.get("id") is not None and method:
        send(
            {
                "id": message["id"],
                "error": {"code": -32601, "message": "Method not found"},
            }
        )


def main():
    while True:
        message = backlog.popleft() if backlog else read_message()
        if message is None:
            return
        handle(message)


if __name__ == "__main__":
    main()
