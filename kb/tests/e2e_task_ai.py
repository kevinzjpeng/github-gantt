#!/usr/bin/env python3
"""E2E test for task AI guidance / reply / investigation actions.

Runs the kb binary against mock AI (OpenAI protocol) and mock GitHub servers,
exercises the new endpoints and asserts on HTTP responses and DB state.
"""

import base64
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import threading
import time
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

KB_PORT = 18299
AI_PORT = 18301
GH_PORT = 18302
KB = f"http://127.0.0.1:{KB_PORT}"
AI = f"http://127.0.0.1:{AI_PORT}"
GH = f"http://127.0.0.1:{GH_PORT}"
RUN_DIR = "/tmp/kb-e2e-task-ai"
BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "debug", "kb")

results = []


def check(name, ok, detail=""):
    results.append((name, ok, detail))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f"  [{detail}]" if detail and not ok else ""))


# ---------------------------------------------------------------- mock servers
class HandlerAI(BaseHTTPRequestHandler):
    calls = []  # list of (kind, user_prompt)
    lock = threading.Lock()

    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers["Content-Length"])
        raw = self.rfile.read(length)
        body = json.loads(raw)
        messages = body.get("messages", [])
        system = next((m["content"] for m in messages if m["role"] == "system"), "")
        user = next((m["content"] for m in messages if m["role"] == "user"), "")
        with HandlerAI.lock:
            if "代码调研助手" in system:
                HandlerAI.calls.append(("investigation", user))
                n = sum(1 for c in HandlerAI.calls if c[0] == "investigation")
                if n % 2 == 1:
                    content = json.dumps(
                        {"action": "tool", "tool": "read_file", "args": {"path": "src/app.py"}},
                        ensure_ascii=False,
                    )
                else:
                    content = json.dumps(
                        {"action": "final", "reply": "mock 建议回复：请检查 reconnect 逻辑", "action_plan": "# 行动计划\n## 问题概述\nmock 根因分析\n## 修复步骤\n1. 修改 src/app.py"},
                        ensure_ascii=False,
                    )
            elif "资深工程师助手" in system:
                HandlerAI.calls.append(("reply", user))
                content = "这是 mock 回复建议：请检查 reconnect 逻辑。"
            else:
                HandlerAI.calls.append(("other", user))
                content = "ok"
        payload = json.dumps(
            {"choices": [{"message": {"role": "assistant", "content": content}}]}
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
        self.wfile.flush()


class HandlerGH(BaseHTTPRequestHandler):
    hits = {}
    lock = threading.Lock()

    def log_message(self, *args):
        pass

    def _send(self, obj):
        payload = json.dumps(obj).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        path = self.path
        with HandlerGH.lock:
            key = path.split("?")[0]
            HandlerGH.hits[key] = HandlerGH.hits.get(key, 0) + 1
            auth = self.headers.get("Authorization", "")
            if auth != "Bearer mock-token":
                self.send_response(401)
                self.end_headers()
                return
        if "/git/trees/HEAD" in path:
            self._send(
                {
                    "sha": "head",
                    "truncated": False,
                    "tree": [
                        {"type": "blob", "path": "src/app.py", "size": 64},
                        {"type": "tree", "path": "src"},
                    ],
                }
            )
        elif "/contents/" in path:
            content = base64.b64encode("def reconnect():\n    return session_timeout()\n".encode()).decode()
            self._send({"encoding": "base64", "content": content})
        elif "/issues/42/comments" in path:
            self._send(
                [
                    {
                        "user": {"login": "alice"},
                        "created_at": "2026-11-30T10:00:00Z",
                        "body": "Crash happens on reconnect.",
                    }
                ]
            )
        elif "/search/code" in path:
            self._send(
                {
                    "total_count": 1,
                    "items": [{"path": "src/app.py", "html_url": "https://example.com/blob/1"}],
                }
            )
        else:
            self.send_response(404)
            self.end_headers()


def start_server(port, handler):
    server = ThreadingHTTPServer(("127.0.0.1", port), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def prepare_local_repo():
    """Investigations read code from a local git cache, so give octo/demo a real
    checkout whose origin is a local bare repository."""
    origin = os.path.join(RUN_DIR, "origin.git")
    work = os.path.join(RUN_DIR, "work")
    os.makedirs(os.path.join(work, "src"))
    with open(os.path.join(work, "src", "app.py"), "w") as handle:
        handle.write("def reconnect():\n    return session_timeout()\n")
    env = dict(os.environ, GIT_AUTHOR_NAME="e2e", GIT_AUTHOR_EMAIL="e2e@example.com",
               GIT_COMMITTER_NAME="e2e", GIT_COMMITTER_EMAIL="e2e@example.com")
    subprocess.run(["git", "init", "-q", work], check=True)
    subprocess.run(["git", "-C", work, "add", "."], check=True)
    subprocess.run(["git", "-C", work, "commit", "-qm", "fixture"], check=True, env=env)
    subprocess.run(["git", "clone", "-q", "--bare", work, origin], check=True)
    cache = os.path.join(RUN_DIR, "cache", "octo__demo")
    os.makedirs(os.path.dirname(cache), exist_ok=True)
    subprocess.run(["git", "clone", "-q", origin, cache], check=True)
    return cache


# ---------------------------------------------------------------- http client
class Client:
    """Manual cookie handling: the app issues Secure cookies, which urllib's
    CookieJar refuses to store for plain-HTTP localhost origins, and it sends
    them on the redirect hop that auto-redirect would swallow."""

    def __init__(self):
        self.token = None
        self.opener = urllib.request.build_opener(NoRedirect)

    def request(self, method, url, data=None, form=True):
        headers = {}
        if self.token:
            headers["Cookie"] = f"session_token={self.token}"
        body = None
        if data is not None:
            body = urllib.parse.urlencode(data).encode() if form else json.dumps(data).encode()
            headers["Content-Type"] = (
                "application/x-www-form-urlencoded" if form else "application/json"
            )
        req = urllib.request.Request(url, data=body, headers=headers, method=method)
        try:
            resp = self.opener.open(req, timeout=15)
            self.capture(resp.headers)
            return resp.status, resp.read().decode()
        except urllib.error.HTTPError as error:
            self.capture(error.headers)
            return error.code, error.read().decode()

    def capture(self, headers):
        match = re.search(r"session_token=([^;]+)", headers.get("Set-Cookie") or "")
        if match and match.group(1):
            self.token = match.group(1)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def client():
    return Client()


def request(opener, method, url, data=None, form=True):
    return opener.request(method, url, data=data, form=form)


def extract_csrf(html):
    match = re.search(r'name="csrf_token" value="([^"]+)"', html)
    return match.group(1) if match else None


def wait_done(opener, url, seconds=30):
    deadline = time.time() + seconds
    data = None
    while time.time() < deadline:
        status, body = request(opener, "GET", url, form=False)
        if status == 200:
            data = json.loads(body)
            if not data.get("running"):
                return data
        time.sleep(0.3)
    raise RuntimeError(f"investigation still running after {seconds}s: {data}")


# ---------------------------------------------------------------- main
def main():
    shutil.rmtree(RUN_DIR, ignore_errors=True)
    os.makedirs(RUN_DIR)

    start_server(AI_PORT, HandlerAI)
    start_server(GH_PORT, HandlerGH)

    env = dict(os.environ, KB_PORT=str(KB_PORT))
    log_path = os.path.join(RUN_DIR, "server.log")
    log_file = open(log_path, "w")
    proc = subprocess.Popen([os.path.abspath(BIN)], cwd=RUN_DIR, env=env,
                            stdout=log_file, stderr=subprocess.STDOUT)
    conn = None
    try:
        time.sleep(1.5)
        owner = client()
        status, _ = request(owner, "GET", f"{KB}/login", form=False)
        check("server up", status == 200, f"status={status}")

        status, _ = request(owner, "POST", f"{KB}/register", {
            "username": "owner", "password": "Password123", "display_name": "Owner"})
        check("register owner", status in (200, 302, 303), f"status={status}")

        conn = sqlite3.connect(os.path.join(RUN_DIR, "kb.db"))
        conn.execute("UPDATE users SET role='admin' WHERE username='owner'")
        conn.commit()

        status, _ = request(owner, "POST", f"{KB}/login", {
            "username": "owner", "password": "Password123"})
        check("login owner", status in (200, 302, 303), f"status={status}")

        status, body = request(owner, "GET", f"{KB}/projects", form=False)
        csrf = extract_csrf(body)
        check("project page csrf", csrf is not None)
        status, body = request(owner, "POST", f"{KB}/projects/create",
                               {"name": "E2E", "description": "", "csrf_token": csrf})
        check("create project", status in (200, 302, 303), f"status={status}")
        project_id = conn.execute("SELECT id FROM projects WHERE name='E2E'").fetchone()[0]

        conn.execute(
            "INSERT INTO github_connectors (name, base_url, token, enabled) VALUES ('mock', ?, 'mock-token', 1)",
            (GH,))
        connector_id = conn.execute(
            "SELECT id FROM github_connectors WHERE name='mock'").fetchone()[0]
        conn.execute(
            "INSERT INTO github_repos (connector_id, project_id, full_name) VALUES (?, ?, 'octo/demo')",
            (connector_id, project_id))
        repo_id = conn.execute(
            "SELECT id FROM github_repos WHERE full_name='octo/demo'").fetchone()[0]
        conn.execute(
            "INSERT INTO tasks (project_id, title, description, source, github_repo_id, github_issue_number, github_issue_url, created_by_name) VALUES (?, 'Reconnect crash', 'App crashes after reconnect.', 'github', ?, 42, ?, 'e2e')",
            (project_id, repo_id, "https://github.com/octo/demo/issues/42"))
        conn.commit()
        task_id = conn.execute(
            "SELECT id FROM tasks WHERE github_issue_number=42").fetchone()[0]

        for key, value in [("ai_protocol", "openai"), ("ai_api_url", f"{AI}/v1/chat/completions"),
                           ("ai_api_key", "mock"), ("ai_model", "mock-model"),
                           ("ai_investigation_steps", "4"), ("ai_deep_investigation_steps", "8"),
                           ("repo_cache_dir", os.path.join(RUN_DIR, "cache"))]:
            conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)", (key, value))
        conn.commit()
        prepare_local_repo()

        status, body = request(owner, "GET", f"{KB}/tasks/{task_id}", form=False)
        page_csrf = extract_csrf(body)
        check("task page shows guidance card", "调研设置与历史" in body)
        check("task page shows reply button", "生成回复建议" in body)
        check("task page shows investigate button", "AI 调研代码" in body)
        check("task page shows deep button", "30 步深度调研" in body)

        form_start = body.find('action="/tasks/{id}/guidance"'.format(id=task_id))
        form_end = body.find("</form>", form_start)
        guidance_form = body[form_start:form_end] if form_start != -1 else ""
        textarea_in_form = 'name="guidance"' in guidance_form
        check("guidance textarea is inside its form",
              form_start != -1 and textarea_in_form,
              f"textarea in form={textarea_in_form}")

        status, body = request(owner, "POST", f"{KB}/tasks/{task_id}/guidance", {
            "csrf_token": page_csrf, "guidance": "重点排查 session reconnect 逻辑"})
        guidance = conn.execute("SELECT ai_guidance FROM tasks WHERE id=?", (task_id,)).fetchone()[0]
        check("guidance saved", status in (302, 303) and "reconnect" in guidance, f"status={status} value={guidance!r}")

        status, body = request(owner, "POST", f"{KB}/tasks/{task_id}/guidance", {
            "csrf_token": page_csrf, "guidance": "第二轮引导：补充串口日志片段"})
        status, body = request(owner, "GET", f"{KB}/tasks/{task_id}", form=False)
        history_count = body.count("引导说明历史")
        check("guidance history section renders",
              status == 200 and history_count == 1 and "第二轮引导：补充串口日志片段" in body,
              f"status={status} history_count={history_count}")
        check("guidance history keeps previous version",
              "重点排查 session reconnect 逻辑" in body,
              "previous guidance missing from history")

        status, body = request(owner, "POST", f"{KB}/tasks/{task_id}/ai-reply", {"csrf_token": page_csrf})
        reply = json.loads(body) if status == 200 else {}
        check("reply endpoint returns JSON reply", status == 200 and "reconnect" in reply.get("reply", ""), f"status={status} body={body[:120]}")
        row = conn.execute(
            "SELECT kind, status, content FROM task_ai_outputs WHERE task_id=? ORDER BY id DESC LIMIT 1",
            (task_id,)).fetchone()
        check("reply persisted", row == ("reply", "ok", reply.get("reply", "")), f"row={row}")

        status, body = request(owner, "POST", f"{KB}/tasks/{task_id}/ai-investigate", {"csrf_token": page_csrf})
        started = json.loads(body) if status == 200 else {}
        check("investigate started with steps=4", status == 200 and started.get("steps_total") == 4, f"status={status} body={body[:120]}")

        # Deterministic busy check: inject a running row so the guard is not racy.
        owner_id = conn.execute("SELECT id FROM users WHERE username='owner'").fetchone()[0]
        conn.execute(
            "INSERT INTO task_ai_outputs (task_id, user_id, kind, status, steps_total) VALUES (?, ?, 'investigation', 'running', 4)",
            (task_id, owner_id))
        conn.commit()
        busy_row = conn.execute("SELECT MAX(id) FROM task_ai_outputs").fetchone()[0]
        status, body = request(owner, "POST", f"{KB}/tasks/{task_id}/ai-investigate",
                               {"csrf_token": page_csrf, "deep": "1"})
        check("second concurrent investigate rejected 409", status == 409, f"status={status} body={body[:120]}")
        conn.execute("DELETE FROM task_ai_outputs WHERE id=?", (busy_row,))
        conn.commit()

        data = wait_done(owner, f"{KB}/tasks/{task_id}/ai/status")
        inv = next((o for o in data["outputs"] if o["kind"] == "investigation"), None)
        if inv is None or inv["status"] != "ok":
            log_file.flush()
            print("\n--- server.log tail ---")
            print(open(log_path).read()[-3000:])
        check("investigation finishes ok", inv and inv["status"] == "ok", f"inv={inv}")
        check("investigation used 2 steps", inv and inv["steps_used"] == 2, f"steps={inv and inv['steps_used']}")
        check("report contains root cause section", inv and "根因分析" in inv["content"], f"content={inv and inv['content'][:80]}")
        check("local clone used instead of the contents API",
              HandlerGH.hits.get("/repos/octo/demo/contents/src/app.py", 0) == 0,
              f"hits={HandlerGH.hits}")
        inv_users = [u for k, u in HandlerAI.calls if k == "investigation"]
        check("guidance fed to investigation AI", any("第二轮引导：补充串口日志片段" in u for u in inv_users))
        check("observations fed to investigation AI", any("read_file" in u or "app.py" in u for u in inv_users))

        status, body = request(owner, "POST", f"{KB}/tasks/{task_id}/ai-investigate",
                               {"csrf_token": page_csrf, "deep": "1"})
        started = json.loads(body) if status == 200 else {}
        check("deep investigate steps=8", status == 200 and started.get("steps_total") == 8, f"status={status} body={body[:120]}")
        data = wait_done(owner, f"{KB}/tasks/{task_id}/ai/status")
        deep = next(o for o in data["outputs"] if o["kind"] == "investigation" and o["steps_total"] == 8)
        check("deep investigation ok", deep["status"] == "ok", f"inv={deep}")

        status, body = request(owner, "POST", f"{KB}/tasks/{task_id}/ai-reply", {"csrf_token": "wrong"})
        check("bad csrf rejected 403", status == 403, f"status={status}")

        anon = client()
        status, _ = request(anon, "POST", f"{KB}/tasks/{task_id}/ai-reply", {"csrf_token": "x"})
        check("unauthenticated rejected 401", status == 401, f"status={status}")

        other = client()
        request(other, "POST", f"{KB}/register", {
            "username": "outsider", "password": "Password123", "display_name": "Outsider"})
        request(other, "POST", f"{KB}/login", {"username": "outsider", "password": "Password123"})
        status, body = request(other, "GET", f"{KB}/tasks/{task_id}", form=False)
        outside_csrf = extract_csrf(body) or "none"
        status, body = request(other, "POST", f"{KB}/tasks/{task_id}/ai-investigate", {"csrf_token": outside_csrf})
        check("non-member rejected 403", status == 403, f"status={status} body={body[:120]}")

        status, body = request(owner, "GET", f"{KB}/tasks/{task_id}", form=False)
        check("history shows investigation", "代码调研" in body and "行动计划" in body)
        check("history shows reply", "建议回复" in body)
        check("guidance textarea prefilled", "重点排查 session reconnect 逻辑" in body)
        status, _ = request(other, "GET", f"{KB}/tasks/{task_id}/ai/status", form=False)
        check("status endpoint denies non-member", status == 403, f"status={status}")

        failed = [r for r in results if not r[1]]
        print(f"\n{len(results) - len(failed)}/{len(results)} checks passed")
        return 1 if failed else 0
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        conn.close()
    if conn is not None:
        conn.close()


if __name__ == "__main__":
    sys.exit(main())
