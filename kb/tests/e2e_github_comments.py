#!/usr/bin/env python3
"""E2E test for GitHub issue comment sync.

Runs the kb binary against a mock GitHub API, triggers repository syncs and
asserts that comments are cached in SQLite, refreshed on count changes and
shown on the task detail page for members without edit rights.
"""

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

KB_PORT = 18399
GH_PORT = 18402
KB = f"http://127.0.0.1:{KB_PORT}"
GH = f"http://127.0.0.1:{GH_PORT}"
RUN_DIR = "/tmp/kb-e2e-github-comments"
BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "debug", "kb")

results = []


def check(name, ok, detail=""):
    results.append((name, ok, detail))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f"  [{detail}]" if detail and not ok else ""))


class HandlerGH(BaseHTTPRequestHandler):
    hits = {}
    comment_total = 2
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
        path = self.path.split("?")[0]
        with HandlerGH.lock:
            HandlerGH.hits[path] = HandlerGH.hits.get(path, 0) + 1
            total = HandlerGH.comment_total
            if self.headers.get("Authorization") != "Bearer mock-token":
                self.send_response(401)
                self.end_headers()
                return
        if path.endswith("/issues"):
            self._send(
                [
                    {
                        "number": 42,
                        "title": "Screenshot hotkey broken",
                        "body": "Hotkey does nothing on macOS 15.",
                        "state": "open",
                        "html_url": "https://github.com/octo/demo/issues/42",
                        "created_at": "2026-11-01T08:00:00Z",
                        "updated_at": "2026-11-20T08:00:00Z",
                        "labels": [],
                        "assignees": [],
                        "user": {"login": "alice"},
                        "comments": total,
                    },
                    {
                        "number": 43,
                        "title": "No discussion yet",
                        "body": "Fresh issue.",
                        "state": "open",
                        "html_url": "https://github.com/octo/demo/issues/43",
                        "created_at": "2026-11-02T08:00:00Z",
                        "updated_at": "2026-11-02T08:00:00Z",
                        "labels": [],
                        "assignees": [],
                        "user": {"login": "bob"},
                        "comments": 0,
                    },
                ]
            )
        elif path.endswith("/issues/42/comments"):
            all_comments = [
                {
                    "id": 1001,
                    "user": {"login": "alice"},
                    "created_at": "2026-11-02T09:00:00Z",
                    "updated_at": "2026-11-02T09:00:00Z",
                    "body": "Happens after upgrading to **macOS 15**.\n\n- step one\n- step two",
                },
                {
                    "id": 1002,
                    "user": {"login": "kevinzjpeng"},
                    "created_at": "2026-11-03T09:00:00Z",
                    "updated_at": "2026-11-03T09:00:00Z",
                    "body": "Please try the `v2.1` build.",
                },
                {
                    "id": 1003,
                    "user": {"login": "mila"},
                    "created_at": "2026-11-04T09:00:00Z",
                    "updated_at": "2026-11-04T09:00:00Z",
                    "body": "Fixed by #44.",
                },
            ]
            # GitHub returns newest first because the sync asks for direction=desc.
            self._send(list(reversed(all_comments[:total])))
        else:
            self.send_response(404)
            self.end_headers()


def start_server(port, handler):
    server = ThreadingHTTPServer(("127.0.0.1", port), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class Client:
    def __init__(self):
        self.token = None
        self.opener = urllib.request.build_opener(NoRedirect)

    def request(self, method, url, data=None):
        headers = {}
        if self.token:
            headers["Cookie"] = f"session_token={self.token}"
        body = None
        if data is not None:
            body = urllib.parse.urlencode(data).encode()
            headers["Content-Type"] = "application/x-www-form-urlencoded"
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


def extract_csrf(html):
    match = re.search(r'name="csrf_token" value="([^"]+)"', html)
    return match.group(1) if match else None


def sync_repo(owner, repo_id):
    status, body = owner.request("GET", f"{KB}/admin/github")
    csrf = extract_csrf(body)
    status, _ = owner.request("POST", f"{KB}/admin/github/repos/{repo_id}/sync",
                              {"csrf_token": csrf})
    return status, csrf


def comment_rows(conn, task_id):
    return conn.execute(
        "SELECT github_comment_id, author, body, github_created_at FROM github_issue_comments "
        "WHERE task_id=? ORDER BY github_comment_id", (task_id,)).fetchall()


def main():
    shutil.rmtree(RUN_DIR, ignore_errors=True)
    os.makedirs(RUN_DIR)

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
        status, _ = owner.request("GET", f"{KB}/login")
        check("server up", status == 200, f"status={status}")

        owner.request("POST", f"{KB}/register", {
            "username": "owner", "password": "Password123", "display_name": "Owner"})
        conn = sqlite3.connect(os.path.join(RUN_DIR, "kb.db"))
        conn.execute("UPDATE users SET role='admin' WHERE username='owner'")
        conn.commit()
        status, _ = owner.request("POST", f"{KB}/login", {
            "username": "owner", "password": "Password123"})
        check("login owner", status in (200, 302, 303), f"status={status}")

        status, body = owner.request("GET", f"{KB}/projects")
        csrf = extract_csrf(body)
        owner.request("POST", f"{KB}/projects/create", {"name": "E2E", "description": "", "csrf_token": csrf})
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
        conn.commit()

        status, _ = sync_repo(owner, repo_id)
        check("first sync redirects", status in (302, 303), f"status={status}")
        task_id = conn.execute(
            "SELECT id FROM tasks WHERE github_issue_number=42").fetchone()[0]
        rows = comment_rows(conn, task_id)
        check("two comments cached", len(rows) == 2, f"rows={len(rows)}")
        check("comment bodies cached", rows and "macOS 15" in rows[0][2] and rows[1][2].endswith("build."),
              f"rows={rows}")
        total, synced_at = conn.execute(
            "SELECT github_comments_total, github_comments_synced_at FROM tasks WHERE id=?",
            (task_id,)).fetchone()
        check("total marker stored", total == 2 and synced_at, f"total={total} synced_at={synced_at}")
        run_message = conn.execute(
            "SELECT message FROM github_sync_runs ORDER BY id DESC LIMIT 1").fetchone()[0]
        check("sync message mentions comments", "同步评论 1 个 Issue" in run_message, run_message)
        comments_hits = HandlerGH.hits.get("/repos/octo/demo/issues/42/comments", 0)
        check("comments fetched once", comments_hits == 1, f"hits={comments_hits}")
        zero_hits = HandlerGH.hits.get("/repos/octo/demo/issues/43/comments", 0)
        check("zero-comment issue never fetched comments", zero_hits == 0, f"hits={zero_hits}")

        status, _ = sync_repo(owner, repo_id)
        comments_hits = HandlerGH.hits.get("/repos/octo/demo/issues/42/comments", 0)
        check("unchanged count skips comment fetch", comments_hits == 1, f"hits={comments_hits}")

        status, body = owner.request("GET", f"{KB}/tasks/{task_id}")
        check("detail page shows GitHub comment card", f"GitHub 评论（2）" in body, f"status={status}")
        check("detail page shows comment authors", "alice" in body and "kevinzjpeng" in body)
        check("detail page keeps raw markdown for rendering", "**macOS 15**" in body)
        check("shared markdown renderer is outside the editor block",
              body.find("window.renderMarkdown") != -1
              and ('id="task-tabs"' not in body
                   or body.find("window.renderMarkdown") < body.find('id="task-tabs"')))

        with HandlerGH.lock:
            HandlerGH.comment_total = 3
        status, _ = sync_repo(owner, repo_id)
        rows = comment_rows(conn, task_id)
        total = conn.execute(
            "SELECT github_comments_total FROM tasks WHERE id=?", (task_id,)).fetchone()[0]
        check("count change refreshes cache", len(rows) == 3 and total == 3, f"rows={len(rows)} total={total}")
        status, body = owner.request("GET", f"{KB}/tasks/{task_id}")
        check("detail page shows the new count", "GitHub 评论（3）" in body and "Fixed by #44" in body)

        with HandlerGH.lock:
            HandlerGH.comment_total = 1
        sync_repo(owner, repo_id)
        rows = comment_rows(conn, task_id)
        check("deleted comments drop from cache", len(rows) == 1 and rows[0][0] == 1001, f"rows={rows}")

        local_task = conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?, 'local work')", (project_id,))
        conn.commit()
        local_id = local_task.lastrowid
        status, body = owner.request("GET", f"{KB}/tasks/{local_id}")
        check("local tasks have no GitHub comment card", "GitHub 评论" not in body)

        member = client()
        member.request("POST", f"{KB}/register", {
            "username": "viewer", "password": "Password123", "display_name": "Viewer"})
        viewer_id = conn.execute("SELECT id FROM users WHERE username='viewer'").fetchone()[0]
        conn.execute("INSERT INTO project_members (project_id, user_id, role) VALUES (?, ?, 'member')",
                     (project_id, viewer_id))
        conn.commit()
        member.request("POST", f"{KB}/login", {"username": "viewer", "password": "Password123"})
        status, body = member.request("GET", f"{KB}/tasks/{task_id}")
        check("member sees GitHub comments without editor tabs",
              "GitHub 评论（1）" in body and 'id="task-tabs"' not in body,
              f"status={status}")
        check("member page still ships the markdown renderer", "window.renderMarkdown" in body)
        check("member page includes the comment render pass", "data-github-comment-raw" in body)

        failed = [r for r in results if not r[1]]
        print(f"\n{len(results) - len(failed)}/{len(results)} checks passed")
        if failed:
            log_file.flush()
            print("\n--- server.log tail ---")
            print(open(log_path).read()[-3000:])
        return 1 if failed else 0
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        if conn is not None:
            conn.close()


if __name__ == "__main__":
    sys.exit(main())
