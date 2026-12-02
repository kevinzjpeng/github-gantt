#!/usr/bin/env python3
"""E2E test for the intelligence page batch review (multi-select adopt).

Boots the kb binary with a mock OpenAI-compatible provider, runs a real
global analysis so fingerprints are current, then exercises the batch-review
endpoint and asserts on HTTP responses and database state.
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

KB_PORT = 18311
AI_PORT = 18312
KB = f"http://127.0.0.1:{KB_PORT}"
RUN_DIR = "/tmp/kb-e2e-batch-review"
BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "debug", "kb")

ANALYSIS_JSON = json.dumps(
    {
        "action": "fix_now",
        "severity": 1,
        "impact_scope": 1,
        "urgency": 1,
        "regression": 0,
        "user_reach": 1,
        "workaround_penalty": 0,
        "confidence": 0.8,
        "reason": "mock analysis",
        "evidence": ["mock evidence"],
    },
    ensure_ascii=False,
)

results = []


def check(name, ok, detail=""):
    results.append((name, ok, detail))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f"  [{detail}]" if detail and not ok else ""))


class HandlerAI(BaseHTTPRequestHandler):
    hits = 0
    lock = threading.Lock()

    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers["Content-Length"])
        self.rfile.read(length)
        with HandlerAI.lock:
            HandlerAI.hits += 1
        payload = json.dumps(
            {"choices": [{"message": {"role": "assistant", "content": ANALYSIS_JSON}}]}
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
        self.wfile.flush()


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


class Client:
    def __init__(self):
        self.token = None
        self.opener = urllib.request.build_opener(NoRedirect)

    def request(self, method, url, data=None, pairs=None):
        headers = {}
        if self.token:
            headers["Cookie"] = f"session_token={self.token}"
        body = None
        if pairs is not None:
            body = urllib.parse.urlencode(pairs).encode()
            headers["Content-Type"] = "application/x-www-form-urlencoded"
        elif data is not None:
            body = urllib.parse.urlencode(data).encode()
            headers["Content-Type"] = "application/x-www-form-urlencoded"
        req = urllib.request.Request(url, data=body, headers=headers, method=method)
        try:
            resp = self.opener.open(req, timeout=15)
            self.capture(resp.headers)
            return resp.status, dict(resp.headers), resp.read().decode()
        except urllib.error.HTTPError as error:
            self.capture(error.headers)
            return error.code, dict(error.headers), error.read().decode()

    def capture(self, headers):
        match = re.search(r"session_token=([^;]+)", headers.get("Set-Cookie") or "")
        if match and match.group(1):
            self.token = match.group(1)


def hget(headers, name):
    for key, value in headers.items():
        if key.lower() == name.lower():
            return value
    return ""


def extract_csrf(html):
    match = re.search(r'name="csrf_token" value="([^"]+)"', html)
    return match.group(1) if match else None


def main():
    shutil.rmtree(RUN_DIR, ignore_errors=True)
    os.makedirs(RUN_DIR)

    server = ThreadingHTTPServer(("127.0.0.1", AI_PORT), HandlerAI)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    env = dict(os.environ, KB_PORT=str(KB_PORT), E2E_BATCH_AI_KEY="mock")
    log_file = open(os.path.join(RUN_DIR, "server.log"), "w")
    proc = subprocess.Popen(
        [os.path.abspath(BIN)],
        cwd=RUN_DIR,
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    conn = None
    try:
        time.sleep(1.5)
        admin = Client()
        status, _, _ = admin.request("GET", f"{KB}/login")
        check("server up", status == 200, f"status={status}")

        status, _, _ = admin.request(
            "POST",
            f"{KB}/register",
            {"username": "owner", "password": "Password123", "display_name": "Owner"},
        )
        check("register admin", status in (200, 302, 303), f"status={status}")

        conn = sqlite3.connect(os.path.join(RUN_DIR, "kb.db"))
        conn.execute("UPDATE users SET role='admin' WHERE username='owner'")
        conn.commit()

        status, _, _ = admin.request(
            "POST",
            f"{KB}/login",
            {"username": "owner", "password": "Password123"},
        )
        check("login admin", status in (200, 302, 303), f"status={status}")

        status, _, body = admin.request("GET", f"{KB}/projects")
        csrf = extract_csrf(body)
        status, _, _ = admin.request(
            "POST",
            f"{KB}/projects/create",
            {"name": "E2E", "description": "", "csrf_token": csrf},
        )
        check("create project", status in (200, 302, 303), f"status={status}")
        project_id = conn.execute("SELECT id FROM projects WHERE name='E2E'").fetchone()[0]

        conn.execute(
            "INSERT INTO github_connectors (name, base_url, token, enabled) VALUES ('mock', 'https://github.invalid', 'mock', 1)"
        )
        connector_id = conn.execute(
            "SELECT id FROM github_connectors WHERE name='mock'"
        ).fetchone()[0]
        conn.execute(
            "INSERT INTO github_repos (connector_id, project_id, full_name) VALUES (?, ?, 'octo/demo')",
            (connector_id, project_id),
        )
        repo_id = conn.execute(
            "SELECT id FROM github_repos WHERE full_name='octo/demo'"
        ).fetchone()[0]
        cursor = conn.cursor()
        task_ids = []
        for number, title in [(101, "Reconnect crash"), (102, "USB drop"), (103, "Firmware stall")]:
            cursor.execute(
                "INSERT INTO tasks (project_id, title, description, source, priority, github_repo_id, github_issue_number, github_issue_url, created_by_name) VALUES (?, ?, 'body', 'github', 'low', ?, ?, ?, 'e2e')",
                (project_id, title, repo_id, number, f"https://github.com/octo/demo/issues/{number}"),
            )
            task_ids.append(cursor.lastrowid)
        cursor.execute(
            "INSERT INTO tasks (project_id, title, description, status, priority, created_by_name) VALUES (?, 'Plain task', '', 'todo', 'medium', 'e2e')",
            (project_id,),
        )
        plain_task_id = cursor.lastrowid
        conn.execute(
            "INSERT INTO ai_providers (name, protocol, api_url, secret_ref, model, timeout_seconds, enabled, is_default) VALUES ('mock', 'openai', ?, 'E2E_BATCH_AI_KEY', 'mock-model', 20, 1, 1)",
            (f"http://127.0.0.1:{AI_PORT}/v1/chat/completions",),
        )
        conn.commit()

        status, _, body = admin.request("GET", f"{KB}/tasks/intelligence")
        csrf = extract_csrf(body)
        check(
            "intelligence page renders batch controls",
            status == 200
            and 'id="batch-review-form"' in body
            and 'id="batch-select-all"' in body
            and "批量采纳选中" in body,
            f"status={status}",
        )

        status, headers, _ = admin.request(
            "POST", f"{KB}/tasks/intelligence/run", {"csrf_token": csrf}
        )
        check("run analysis accepted", status == 303, f"status={status}")

        deadline = time.time() + 60
        finished = None
        while time.time() < deadline:
            status, _, body = admin.request("GET", f"{KB}/tasks/intelligence/status")
            if status == 200:
                data = json.loads(body)
                if not data.get("running"):
                    finished = data
                    break
            time.sleep(0.4)
        check(
            "analysis finished ok with 3 issues",
            finished is not None
            and finished.get("report", {}).get("status") == "ok"
            and finished.get("report", {}).get("analyzed_count") == 3,
            f"data={finished}",
        )

        rows = conn.execute(
            "SELECT a.id, a.task_id, a.suggested_priority, a.state FROM ai_issue_analyses a ORDER BY a.id"
        ).fetchall()
        check(
            "three pending analyses created",
            len(rows) == 3 and all(row[3] == "pending" for row in rows),
            f"rows={rows}",
        )

        status, _, body = admin.request("GET", f"{KB}/tasks/intelligence")
        checkbox_count = body.count('class="batch-checkbox"')
        check(
            "page shows one checkbox per eligible suggestion",
            status == 200 and checkbox_count == 3,
            f"count={checkbox_count}",
        )

        first, second, third = rows

        status, _, body = admin.request("GET", f"{KB}/tasks/{first[1]}")
        check(
            "task page shows latest analysis result",
            status == 200
            and "AI 分析结果" in body
            and "立即修复" in body
            and "mock analysis" in body
            and "待审核" in body
            and "建议优先级" in body,
            f"status={status}",
        )
        status, _, body = admin.request("GET", f"{KB}/tasks/{plain_task_id}")
        check(
            "task without analysis shows empty state",
            status == 200 and "暂无分析结果" in body,
            f"status={status}",
        )

        status, headers, _ = admin.request(
            "POST",
            f"{KB}/tasks/intelligence/batch-review",
            pairs=[("csrf_token", csrf), ("ids", first[0]), ("ids", second[0])],
        )
        raw_location = hget(headers, "location")
        location = urllib.parse.unquote(raw_location)
        check(
            "batch adopt redirects with success notice",
            status == 303 and "成功 2 条" in location,
            f"status={status} location={location}",
        )

        priorities = dict(
            conn.execute("SELECT id, priority FROM tasks WHERE id IN (?,?)", (first[1], second[1]))
        )
        check(
            "batch adopt applies suggested priorities",
            priorities.get(first[1]) == first[2] and priorities.get(second[1]) == second[2],
            f"priorities={priorities}",
        )
        states = conn.execute(
            "SELECT id, state FROM ai_issue_analyses WHERE id IN (?,?) ORDER BY id",
            (first[0], second[0]),
        ).fetchall()
        check(
            "batch adopt marks analyses reviewed",
            all(state == "reviewed" for _, state in states),
            f"states={states}",
        )
        events = conn.execute(
            "SELECT COUNT(*) FROM ai_feedback_events WHERE source_type='issue' AND source_id IN (?,?) AND decision='accepted'",
            (first[0], second[0]),
        ).fetchone()[0]
        check("batch adopt records feedback events", events == 2, f"events={events}")

        status, _, body = admin.request("GET", f"{KB}/tasks/{first[1]}")
        check(
            "task page reflects adopted decision",
            status == 200 and ">采纳<" in body and "待审核" not in body,
            f"status={status}",
        )

        status, _, body = admin.request("GET", f"{KB}{raw_location}")
        checkbox_count = body.count('class="batch-checkbox"')
        check(
            "page shrinks to one selectable suggestion",
            status == 200
            and checkbox_count == 1
            and "批量采纳完成：成功 2 条" in body,
            f"count={checkbox_count}",
        )

        status, headers, _ = admin.request(
            "POST",
            f"{KB}/tasks/intelligence/batch-review",
            pairs=[("csrf_token", csrf), ("ids", first[0]), ("ids", second[0])],
        )
        location = urllib.parse.unquote(hget(headers, "location"))
        check(
            "re-adopting processed suggestions is reported",
            status == 303 and "成功 0 条，未处理 2 条" in location,
            f"status={status} location={location}",
        )

        status, headers, _ = admin.request(
            "POST",
            f"{KB}/tasks/intelligence/batch-review",
            pairs=[("csrf_token", "bad"), ("ids", third[0])],
        )
        check("bad CSRF rejected", status == 303 and "error=csrf" in hget(headers, "location"),
              f"status={status} location={hget(headers, 'location')}")

        status, headers, _ = admin.request(
            "POST", f"{KB}/tasks/intelligence/batch-review", {"csrf_token": csrf}
        )
        location = hget(headers, "location")
        check("empty selection rejected", status == 303 and "error=invalid" in location,
              f"status={status} location={location}")

        anonymous = Client()
        status, headers, _ = anonymous.request(
            "POST",
            f"{KB}/tasks/intelligence/batch-review",
            pairs=[("csrf_token", csrf), ("ids", third[0])],
        )
        check("anonymous batch adopt redirected to login",
              status == 303 and hget(headers, "location") == "/login",
              f"status={status} location={hget(headers, 'location')}")

        member = Client()
        member.request(
            "POST",
            f"{KB}/register",
            {"username": "member", "password": "Password123", "display_name": "Member"},
        )
        member.request(
            "POST",
            f"{KB}/login",
            {"username": "member", "password": "Password123"},
        )
        status, headers, _ = member.request(
            "POST",
            f"{KB}/tasks/intelligence/batch-review",
            pairs=[("csrf_token", csrf), ("ids", third[0])],
        )
        check("non-admin batch adopt redirected home",
              status == 303 and hget(headers, "location") == "/",
              f"status={status} location={hget(headers, 'location')}")

        leftover = conn.execute(
            "SELECT state FROM ai_issue_analyses WHERE id=?", (third[0],)
        ).fetchone()[0]
        check("third suggestion remains pending", leftover == "pending", f"state={leftover}")
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        if conn is not None:
            conn.close()

    failed = [name for name, ok, _ in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} checks passed")
    if failed:
        print("failed:", ", ".join(failed))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
