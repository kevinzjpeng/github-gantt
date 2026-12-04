use bcrypt::{hash, DEFAULT_COST};
use rusqlite::{params, Connection, OptionalExtension};

const CURRENT_SCHEMA_VERSION: i64 = 20;

/// Default label vocabulary seeded on first setup. Type labels classify the
/// kind of issue; platform labels mark affected systems. Both groups are
/// editable from the triage page afterwards.
const DEFAULT_TASK_LABELS: [(&str, &str); 12] = [
    ("type", "软件问题"),
    ("type", "构建问题"),
    ("type", "硬件问题"),
    ("type", "文档"),
    ("type", "需求建议"),
    ("platform", "Linux"),
    ("platform", "Windows"),
    ("platform", "MacOS"),
    ("platform", "安卓"),
    ("platform", "iOS"),
    ("platform", "iPadOS"),
    ("platform", "Web"),
];

#[derive(Debug, PartialEq)]
pub struct MigrationReport {
    pub schema_version: i64,
    pub user_count: i64,
    pub article_count: i64,
    pub project_count: i64,
    pub task_count: i64,
    pub created_default_admin: bool,
}

pub fn initialize(conn: &mut Connection) -> Result<MigrationReport, String> {
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|error| format!("Failed to enable SQLite foreign keys: {}", error))?;

    let version = current_version(conn)?;
    let mut created_default_admin = false;

    for from_version in version..CURRENT_SCHEMA_VERSION {
        let transaction = conn
            .transaction()
            .map_err(|error| format!("Failed to start database migration: {}", error))?;

        match from_version {
            0 => ensure_baseline_schema(&transaction)
                .map_err(|error| format!("Baseline migration failed: {}", error))?,
            1 => ensure_task_management_schema(&transaction)
                .map_err(|error| format!("Task migration failed: {}", error))?,
            2 => ensure_csrf_schema(&transaction)
                .map_err(|error| format!("CSRF migration failed: {}", error))?,
            3 => backfill_feishu_project_members(&transaction)
                .map_err(|error| format!("Feishu member backfill failed: {}", error))?,
            4 => ensure_github_schema(&transaction)
                .map_err(|error| format!("GitHub connector migration failed: {}", error))?,
            5 => ensure_triage_schema(&transaction)
                .map_err(|error| format!("AI triage migration failed: {}", error))?,
            6 => ensure_issue_intelligence_schema(&transaction)
                .map_err(|error| format!("Issue intelligence migration failed: {}", error))?,
            7 => ensure_developer_matching_schema(&transaction)
                .map_err(|error| format!("Developer matching migration failed: {}", error))?,
            8 => ensure_feedback_schema(&transaction)
                .map_err(|error| format!("Feedback migration failed: {}", error))?,
            9 => ensure_feishu_report_schema(&transaction)
                .map_err(|error| format!("Feishu report migration failed: {}", error))?,
            10 => ensure_team_schema(&transaction)
                .map_err(|error| format!("Team migration failed: {}", error))?,
            11 => ensure_user_github_login_schema(&transaction)
                .map_err(|error| format!("GitHub login migration failed: {}", error))?,
            12 => ensure_developer_profile_analyses_schema(&transaction).map_err(|error| {
                format!("Developer profile analysis migration failed: {}", error)
            })?,
            13 => ensure_task_ai_investigation_schema(&transaction)
                .map_err(|error| format!("Task AI investigation migration failed: {}", error))?,
            14 => ensure_task_guidance_edits_schema(&transaction)
                .map_err(|error| format!("Task guidance history migration failed: {}", error))?,
            15 => ensure_project_responsible_team_schema(&transaction)
                .map_err(|error| format!("Project responsible team migration failed: {}", error))?,
            16 => ensure_task_github_created_schema(&transaction)
                .map_err(|error| format!("Task GitHub created time migration failed: {}", error))?,
            17 => ensure_task_label_schema(&transaction)
                .map_err(|error| format!("Task label migration failed: {}", error))?,
            18 => ensure_github_issue_comment_schema(&transaction)
                .map_err(|error| format!("GitHub issue comment migration failed: {}", error))?,
            19 => ensure_resources_schema(&transaction)
                .map_err(|error| format!("Resources migration failed: {}", error))?,
            _ => return Err(format!("Unknown database migration: {}", from_version)),
        }

        if from_version == 0 {
            created_default_admin = ensure_default_admin(&transaction)
                .map_err(|error| format!("Default data migration failed: {}", error))?;
            if created_default_admin {
                eprintln!("Created default admin user (username: admin, password: admin123)");
            }
        }

        transaction
            .execute_batch(&format!("PRAGMA user_version = {}", from_version + 1))
            .map_err(|error| format!("Failed to record migration version: {}", error))?;
        transaction
            .commit()
            .map_err(|error| format!("Failed to commit migration: {}", error))?;
    }

    Ok(MigrationReport {
        schema_version: current_version(conn)?,
        user_count: count_table(conn, "users")?,
        article_count: count_table(conn, "articles")?,
        project_count: count_table(conn, "projects")?,
        task_count: count_table(conn, "tasks")?,
        created_default_admin,
    })
}

fn sqlite_wrapped_error(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(error)))
}

fn current_version(conn: &Connection) -> Result<i64, String> {
    conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .map_err(|error| format!("Failed to read database version: {}", error))
}

fn count_table(conn: &Connection, table: &str) -> Result<i64, String> {
    if !has_table(conn, table).map_err(|error| error.to_string())? {
        return Ok(0);
    }

    conn.query_row(&format!("SELECT COUNT(*) FROM {}", table), [], |row| {
        row.get(0)
    })
    .map_err(|error| format!("Failed to count table {}: {}", table, error))
}

fn has_table(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    let value: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get(0),
    )?;
    Ok(value != 0)
}

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let value: i64 = conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('{}') WHERE name = '{}')",
            table, column
        ),
        [],
        |row| row.get(0),
    )?;
    Ok(value != 0)
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> rusqlite::Result<()> {
    if !has_column(conn, table, column)? {
        conn.execute(
            &format!("ALTER TABLE {} ADD COLUMN {} {}", table, column, definition),
            [],
        )?;
    }
    Ok(())
}

fn ensure_baseline_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS users (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            username TEXT UNIQUE NOT NULL,
            password_hash TEXT NOT NULL,
            display_name TEXT NOT NULL,
            role TEXT NOT NULL DEFAULT 'user',
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS articles (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            author TEXT,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS sessions (
            token TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (user_id) REFERENCES users(id)
        );
        CREATE TABLE IF NOT EXISTS categories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL
        );
        CREATE TABLE IF NOT EXISTS tags (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL
        );
        CREATE TABLE IF NOT EXISTS projects (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            description TEXT,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS article_projects (
            article_id INTEGER,
            project_id INTEGER,
            PRIMARY KEY (article_id, project_id),
            FOREIGN KEY (article_id) REFERENCES articles(id),
            FOREIGN KEY (project_id) REFERENCES projects(id)
        );
        CREATE TABLE IF NOT EXISTS article_categories (
            article_id INTEGER,
            category_id INTEGER,
            PRIMARY KEY (article_id, category_id),
            FOREIGN KEY (article_id) REFERENCES articles(id),
            FOREIGN KEY (category_id) REFERENCES categories(id)
        );
        CREATE TABLE IF NOT EXISTS article_tags (
            article_id INTEGER,
            tag_id INTEGER,
            PRIMARY KEY (article_id, tag_id),
            FOREIGN KEY (article_id) REFERENCES articles(id),
            FOREIGN KEY (tag_id) REFERENCES tags(id)
        );
        CREATE TABLE IF NOT EXISTS roles (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            description TEXT,
            permissions TEXT
        );
        CREATE TABLE IF NOT EXISTS media (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            path TEXT NOT NULL,
            size INTEGER NOT NULL,
            media_type TEXT NOT NULL,
            uploaded_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    )?;

    ensure_column(conn, "users", "feishu_open_id", "TEXT")?;
    ensure_column(conn, "users", "avatar_url", "TEXT")?;
    ensure_column(conn, "users", "en_name", "TEXT")?;
    ensure_column(conn, "articles", "feishu_open_id", "TEXT")?;
    ensure_column(conn, "users", "role_id", "INTEGER REFERENCES roles(id)")?;
    ensure_column(conn, "users", "mcp_token", "TEXT")?;

    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_feishu_open_id ON users(feishu_open_id) WHERE feishu_open_id IS NOT NULL;
        CREATE UNIQUE INDEX IF NOT EXISTS idx_mcp_token ON users(mcp_token) WHERE mcp_token IS NOT NULL;"
    )?;

    ensure_default_roles(conn)
}

fn ensure_default_roles(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "INSERT OR IGNORE INTO roles (name, description, permissions) VALUES
            ('admin', '系统管理员', 'all'),
            ('editor', '内容编辑', 'article:read,article:write,category:read'),
            ('viewer', '普通用户', 'article:read');",
    )?;

    sync_default_role_ids(conn)
}

fn sync_default_role_ids(conn: &Connection) -> rusqlite::Result<()> {
    for (role_name, user_role) in [("admin", "admin"), ("editor", "user"), ("viewer", "viewer")] {
        let role_id = conn
            .query_row("SELECT id FROM roles WHERE name = ?1", [role_name], |row| {
                row.get::<_, i64>(0)
            })
            .optional()?;

        if let Some(role_id) = role_id {
            conn.execute(
                "UPDATE users SET role_id = ?1 WHERE role = ?2 AND role_id IS NULL",
                params![role_id, user_role],
            )?;
        }
    }

    Ok(())
}

fn ensure_default_admin(conn: &Connection) -> rusqlite::Result<bool> {
    let admin_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM users WHERE username = 'admin'",
        [],
        |row| row.get(0),
    )?;

    if admin_exists != 0 {
        return Ok(false);
    }

    let password_hash = hash("admin123", DEFAULT_COST).map_err(sqlite_wrapped_error)?;
    conn.execute(
        "INSERT INTO users (username, password_hash, display_name, role) VALUES ('admin', ?1, 'Admin', 'admin')",
        [password_hash],
    )?;
    sync_default_role_ids(conn)?;
    Ok(true)
}

fn ensure_task_management_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(conn, "projects", "start_date", "TEXT")?;
    ensure_column(conn, "projects", "end_date", "TEXT")?;
    ensure_column(conn, "projects", "archived_at", "DATETIME")?;

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_members (
            project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            role TEXT NOT NULL CHECK(role IN ('owner', 'member')),
            joined_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY (project_id, user_id)
        );
        CREATE TABLE IF NOT EXISTS tasks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 200),
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'todo' CHECK(status IN ('todo', 'in_progress', 'in_review', 'done', 'cancelled')),
            priority TEXT NOT NULL DEFAULT 'medium' CHECK(priority IN ('low', 'medium', 'high', 'urgent')),
            assignee_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            start_date TEXT CHECK(start_date IS NULL OR length(start_date) = 10),
            due_date TEXT CHECK(due_date IS NULL OR length(due_date) = 10),
            created_by_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            created_by_name TEXT NOT NULL DEFAULT '',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            completed_at TEXT CHECK(completed_at IS NULL OR length(completed_at) = 10)
        );
        CREATE TABLE IF NOT EXISTS task_comments (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            author_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            author_name TEXT NOT NULL DEFAULT '',
            content TEXT NOT NULL CHECK(length(trim(content)) BETWEEN 1 AND 5000),
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS task_activities (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            actor_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            actor_name TEXT NOT NULL DEFAULT '',
            action TEXT NOT NULL CHECK(length(trim(action)) BETWEEN 1 AND 80),
            details TEXT NOT NULL DEFAULT '{}',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_project_members_user ON project_members(user_id);
        CREATE INDEX IF NOT EXISTS idx_tasks_project_status ON tasks(project_id, status);
        CREATE INDEX IF NOT EXISTS idx_tasks_assignee_status ON tasks(assignee_id, status);
        CREATE INDEX IF NOT EXISTS idx_tasks_due_date ON tasks(due_date);
        CREATE INDEX IF NOT EXISTS idx_task_comments_task_created ON task_comments(task_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_task_activities_task_created ON task_activities(task_id, created_at);"
    )?;

    backfill_project_owners(conn)
}

fn backfill_project_owners(conn: &Connection) -> rusqlite::Result<()> {
    let owner_id = conn
        .query_row(
            "SELECT id FROM users WHERE role = 'admin' ORDER BY id LIMIT 1",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .or(conn
            .query_row("SELECT id FROM users ORDER BY id LIMIT 1", [], |row| {
                row.get::<_, i64>(0)
            })
            .optional()?)
        .unwrap_or(0);

    if owner_id != 0 {
        conn.execute(
            "INSERT INTO project_members (project_id, user_id, role)
             SELECT id, ?1, 'owner' FROM projects p
             WHERE NOT EXISTS (
                 SELECT 1 FROM project_members pm
                 WHERE pm.project_id = p.id AND pm.role = 'owner'
             )
             ON CONFLICT(project_id, user_id) DO UPDATE SET role = 'owner'",
            [owner_id],
        )?;
    }

    Ok(())
}

fn ensure_csrf_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(conn, "sessions", "csrf_token", "TEXT")
}

// The Feishu directory is the source of project membership, so projects that
// existed before this rule gets onboarding catch-up rows.
fn backfill_feishu_project_members(conn: &Connection) -> rusqlite::Result<()> {
    let added = conn.execute(
        "INSERT INTO project_members (project_id, user_id, role)
         SELECT p.id, u.id, 'member'
           FROM projects p
           CROSS JOIN users u
          WHERE u.feishu_open_id IS NOT NULL
            AND NOT EXISTS (
                    SELECT 1 FROM project_members pm
                    WHERE pm.project_id = p.id AND pm.user_id = u.id
                )",
        [],
    )?;

    if added > 0 {
        eprintln!("Backfilled {} Feishu project memberships", added);
    }
    Ok(())
}

/// GitHub issues become tasks, so the connector, the watched repository list and
/// the per-issue link all live here. Tokens stay server side: templates only ever
/// receive a masked value, and no query in this module puts one in a log line.
fn ensure_github_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS github_connectors (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            base_url TEXT NOT NULL DEFAULT 'https://api.github.com',
            token TEXT NOT NULL DEFAULT '',
            account_login TEXT,
            enabled INTEGER NOT NULL DEFAULT 1,
            last_checked_at DATETIME,
            last_error TEXT,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS github_repos (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            connector_id INTEGER NOT NULL REFERENCES github_connectors(id) ON DELETE CASCADE,
            project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            full_name TEXT NOT NULL,
            labels TEXT NOT NULL DEFAULT '',
            enabled INTEGER NOT NULL DEFAULT 1,
            last_synced_at DATETIME,
            last_result TEXT NOT NULL DEFAULT '',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE (connector_id, full_name, project_id)
        );
        CREATE TABLE IF NOT EXISTS github_sync_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            repo_id INTEGER NOT NULL REFERENCES github_repos(id) ON DELETE CASCADE,
            trigger_kind TEXT NOT NULL CHECK(trigger_kind IN ('manual', 'auto')),
            status TEXT NOT NULL CHECK(status IN ('ok', 'error')),
            created_count INTEGER NOT NULL DEFAULT 0,
            updated_count INTEGER NOT NULL DEFAULT 0,
            unchanged_count INTEGER NOT NULL DEFAULT 0,
            local_newer_count INTEGER NOT NULL DEFAULT 0,
            ignored_count INTEGER NOT NULL DEFAULT 0,
            duration_seconds INTEGER NOT NULL DEFAULT 0,
            message TEXT NOT NULL DEFAULT '',
            started_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_github_repos_project ON github_repos(project_id, enabled);
        CREATE INDEX IF NOT EXISTS idx_github_sync_runs_repo ON github_sync_runs(repo_id, started_at);"
    )?;

    ensure_column(
        conn,
        "tasks",
        "github_repo_id",
        "INTEGER REFERENCES github_repos(id) ON DELETE SET NULL",
    )?;
    ensure_column(conn, "tasks", "github_issue_number", "INTEGER")?;
    ensure_column(conn, "tasks", "github_issue_url", "TEXT")?;
    ensure_column(conn, "tasks", "github_updated_at", "DATETIME")?;
    ensure_column(conn, "tasks", "github_synced_at", "DATETIME")?;
    ensure_column(conn, "tasks", "source", "TEXT NOT NULL DEFAULT 'manual'")?;

    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_tasks_github_issue
            ON tasks(github_repo_id, github_issue_number) WHERE github_repo_id IS NOT NULL;",
    )
}

fn ensure_triage_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_triage_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            trigger_kind TEXT NOT NULL CHECK(trigger_kind IN ('manual', 'auto')),
            status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running', 'ok', 'error')),
            scanned_count INTEGER NOT NULL DEFAULT 0,
            suggested_count INTEGER NOT NULL DEFAULT 0,
            unchanged_count INTEGER NOT NULL DEFAULT 0,
            skipped_count INTEGER NOT NULL DEFAULT 0,
            error_count INTEGER NOT NULL DEFAULT 0,
            duration_seconds INTEGER NOT NULL DEFAULT 0,
            message TEXT NOT NULL DEFAULT '',
            started_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS ai_triage_suggestions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id INTEGER NOT NULL REFERENCES ai_triage_runs(id) ON DELETE CASCADE,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            kind TEXT NOT NULL DEFAULT 'classification' CHECK(kind IN ('classification', 'assignment')),
            suggested_status TEXT NOT NULL CHECK(suggested_status IN ('todo', 'in_progress', 'in_review', 'done', 'cancelled')),
            suggested_priority TEXT NOT NULL CHECK(suggested_priority IN ('low', 'medium', 'high', 'urgent')),
            reason TEXT NOT NULL DEFAULT '',
            fingerprint TEXT NOT NULL,
            state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending', 'applied', 'rejected', 'superseded', 'unchanged')),
            decided_by_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            decided_by_name TEXT NOT NULL DEFAULT '',
            decided_at DATETIME,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_ai_triage_suggestions_run ON ai_triage_suggestions(run_id);
        CREATE INDEX IF NOT EXISTS idx_ai_triage_suggestions_task_state ON ai_triage_suggestions(task_id, state);
        CREATE INDEX IF NOT EXISTS idx_ai_triage_suggestions_state_created ON ai_triage_suggestions(state, created_at);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_ai_triage_suggestions_one_pending
            ON ai_triage_suggestions(task_id) WHERE state = 'pending';"
    )
}

fn ensure_issue_intelligence_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_providers (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            protocol TEXT NOT NULL CHECK(protocol IN ('openai', 'anthropic')),
            api_url TEXT NOT NULL,
            secret_ref TEXT NOT NULL DEFAULT '',
            secret_cipher TEXT NOT NULL DEFAULT '',
            model TEXT NOT NULL,
            timeout_seconds INTEGER NOT NULL DEFAULT 30,
            prompt TEXT NOT NULL DEFAULT '',
            enabled INTEGER NOT NULL DEFAULT 1,
            is_default INTEGER NOT NULL DEFAULT 0,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_ai_providers_one_default
            ON ai_providers(is_default) WHERE is_default = 1;
        CREATE TABLE IF NOT EXISTS github_issue_context (
            task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
            repo_id INTEGER REFERENCES github_repos(id) ON DELETE SET NULL,
            issue_number INTEGER NOT NULL,
            snapshot_json TEXT NOT NULL,
            fingerprint TEXT NOT NULL,
            captured_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS ai_analysis_reports (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            triggered_by_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            status TEXT NOT NULL DEFAULT 'running' CHECK(status IN ('running', 'ok', 'error')),
            scanned_count INTEGER NOT NULL DEFAULT 0,
            analyzed_count INTEGER NOT NULL DEFAULT 0,
            duplicate_count INTEGER NOT NULL DEFAULT 0,
            stale_count INTEGER NOT NULL DEFAULT 0,
            error_count INTEGER NOT NULL DEFAULT 0,
            duration_seconds INTEGER NOT NULL DEFAULT 0,
            message TEXT NOT NULL DEFAULT '',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS ai_issue_analyses (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            report_id INTEGER NOT NULL REFERENCES ai_analysis_reports(id) ON DELETE CASCADE,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            provider_id INTEGER REFERENCES ai_providers(id) ON DELETE SET NULL,
            action TEXT NOT NULL CHECK(action IN ('fix_now', 'needs_repro', 'needs_info', 'duplicate', 'likely_fixed', 'close_as_stale', 'backlog', 'feature_candidate')),
            severity REAL NOT NULL DEFAULT 0,
            impact_scope REAL NOT NULL DEFAULT 0,
            urgency REAL NOT NULL DEFAULT 0,
            regression REAL NOT NULL DEFAULT 0,
            user_reach REAL NOT NULL DEFAULT 0,
            workaround_penalty REAL NOT NULL DEFAULT 0,
            confidence REAL NOT NULL DEFAULT 0,
            score INTEGER NOT NULL DEFAULT 0,
            suggested_priority TEXT NOT NULL CHECK(suggested_priority IN ('low', 'medium', 'high', 'urgent')),
            reason TEXT NOT NULL DEFAULT '',
            evidence_json TEXT NOT NULL DEFAULT '[]',
            fingerprint TEXT NOT NULL,
            state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending', 'reviewed', 'dismissed')),
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(report_id, task_id)
        );
        CREATE INDEX IF NOT EXISTS idx_issue_analyses_report ON ai_issue_analyses(report_id, score DESC);
        CREATE INDEX IF NOT EXISTS idx_issue_analyses_task ON ai_issue_analyses(task_id, id DESC);
        CREATE TABLE IF NOT EXISTS ai_issue_clusters (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            report_id INTEGER NOT NULL REFERENCES ai_analysis_reports(id) ON DELETE CASCADE,
            kind TEXT NOT NULL CHECK(kind IN ('duplicate', 'release_blocker', 'stale')),
            title TEXT NOT NULL,
            score REAL NOT NULL DEFAULT 0,
            task_ids_json TEXT NOT NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_issue_clusters_report ON ai_issue_clusters(report_id, kind);"
    )
}

fn ensure_developer_matching_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS developer_profiles (
            user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
            skills_json TEXT NOT NULL DEFAULT '[]',
            weekly_capacity_hours INTEGER NOT NULL DEFAULT 20 CHECK(weekly_capacity_hours BETWEEN 0 AND 80),
            wip_limit INTEGER NOT NULL DEFAULT 3 CHECK(wip_limit BETWEEN 0 AND 20),
            notes TEXT NOT NULL DEFAULT '',
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS assignment_suggestions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            analysis_id INTEGER NOT NULL REFERENCES ai_issue_analyses(id) ON DELETE CASCADE,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            rank INTEGER NOT NULL CHECK(rank BETWEEN 1 AND 3),
            score REAL NOT NULL DEFAULT 0,
            skill_fit REAL NOT NULL DEFAULT 0,
            availability REAL NOT NULL DEFAULT 0,
            history_score REAL NOT NULL DEFAULT 0,
            matched_skills_json TEXT NOT NULL DEFAULT '[]',
            evidence_json TEXT NOT NULL DEFAULT '[]',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(analysis_id, user_id)
        );
        CREATE INDEX IF NOT EXISTS idx_assignment_suggestions_analysis
            ON assignment_suggestions(analysis_id, rank);
        CREATE INDEX IF NOT EXISTS idx_assignment_suggestions_user
            ON assignment_suggestions(user_id, score DESC);"
    )
}

fn ensure_team_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS teams (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE,
            description TEXT NOT NULL DEFAULT '',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE IF NOT EXISTS team_members (
            team_id INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            role TEXT NOT NULL DEFAULT 'member' CHECK(role IN ('member', 'lead')),
            joined_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(team_id, user_id)
        );
        CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(user_id);
        CREATE INDEX IF NOT EXISTS idx_team_members_team ON team_members(team_id);"
    )
}

fn ensure_user_github_login_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(conn, "users", "github_login", "TEXT")?;
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_users_github_login
            ON users(lower(github_login))
            WHERE github_login IS NOT NULL AND github_login <> '';",
    )
}

fn ensure_developer_profile_analyses_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS developer_profile_analyses (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            github_login TEXT NOT NULL,
            provider_id INTEGER,
            status TEXT NOT NULL DEFAULT 'ok',
            skills_json TEXT NOT NULL DEFAULT '[]',
            notes TEXT NOT NULL DEFAULT '',
            stats_json TEXT NOT NULL DEFAULT '{}',
            evidence_json TEXT NOT NULL DEFAULT '{}',
            error TEXT,
            applied_at DATETIME,
            applied_by_id INTEGER,
            dismissed_at DATETIME,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_developer_profile_analyses_user
            ON developer_profile_analyses(user_id, id);",
    )
}

fn ensure_task_ai_investigation_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(conn, "tasks", "ai_guidance", "TEXT NOT NULL DEFAULT ''")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_ai_outputs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            user_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            kind TEXT NOT NULL CHECK(kind IN ('reply', 'investigation')),
            status TEXT NOT NULL DEFAULT 'running'
                CHECK(status IN ('running', 'ok', 'error')),
            guidance TEXT NOT NULL DEFAULT '',
            provider_id INTEGER,
            model TEXT NOT NULL DEFAULT '',
            content TEXT NOT NULL DEFAULT '',
            steps_total INTEGER NOT NULL DEFAULT 0,
            steps_used INTEGER NOT NULL DEFAULT 0,
            requests_used INTEGER NOT NULL DEFAULT 0,
            message TEXT NOT NULL DEFAULT '',
            finished_at DATETIME,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_task_ai_outputs_task
            ON task_ai_outputs(task_id, id);",
    )
}

fn ensure_task_guidance_edits_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_guidance_edits (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            user_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            content TEXT NOT NULL DEFAULT '',
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_task_guidance_edits_task
            ON task_guidance_edits(task_id, id);",
    )
}

fn ensure_project_responsible_team_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(
        conn,
        "project_members",
        "responsible",
        "INTEGER NOT NULL DEFAULT 0",
    )
}

fn ensure_task_github_created_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(conn, "tasks", "github_created_at", "DATETIME")
}

/// Issue comments are cached locally so the task page works without hitting the
/// GitHub API on every view. `github_comments_total` records the count GitHub
/// reported at the last sync; a mismatch (new or deleted comments) triggers a
/// refresh, which is what keeps the cache fresh without polling per comment.
fn ensure_github_issue_comment_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(
        conn,
        "tasks",
        "github_comments_total",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(conn, "tasks", "github_comments_synced_at", "DATETIME")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS github_issue_comments (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            github_comment_id INTEGER NOT NULL,
            author TEXT NOT NULL DEFAULT '',
            body TEXT NOT NULL DEFAULT '',
            github_created_at TEXT,
            github_updated_at TEXT,
            synced_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE (task_id, github_comment_id)
        );
        CREATE INDEX IF NOT EXISTS idx_github_issue_comments_task
            ON github_issue_comments(task_id, github_created_at);",
    )
}

fn ensure_task_label_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_labels (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            group_name TEXT NOT NULL CHECK(group_name IN ('type', 'platform')),
            name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 40),
            sort_order INTEGER NOT NULL DEFAULT 0,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE (name)
        );
        CREATE TABLE IF NOT EXISTS task_label_links (
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            label_id INTEGER NOT NULL REFERENCES task_labels(id) ON DELETE CASCADE,
            source TEXT NOT NULL DEFAULT 'manual' CHECK(source IN ('manual', 'ai')),
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY (task_id, label_id)
        );
        CREATE INDEX IF NOT EXISTS idx_task_label_links_label
            ON task_label_links(label_id);",
    )?;

    let existing: i64 = conn.query_row("SELECT COUNT(*) FROM task_labels", [], |row| row.get(0))?;
    if existing == 0 {
        for (index, (group, name)) in DEFAULT_TASK_LABELS.iter().enumerate() {
            conn.execute(
                "INSERT INTO task_labels (group_name, name, sort_order) VALUES (?1, ?2, ?3)",
                params![group, name, index as i64],
            )?;
        }
    }
    Ok(())
}

fn ensure_feedback_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_feedback_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source_type TEXT NOT NULL CHECK(source_type IN ('triage', 'issue', 'assignment')),
            source_id INTEGER NOT NULL,
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            suggested_priority TEXT CHECK(suggested_priority IN ('low', 'medium', 'high', 'urgent')),
            suggested_assignee_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            decision TEXT NOT NULL CHECK(decision IN ('accepted', 'rejected', 'modified')),
            decided_by_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            decided_by_name TEXT NOT NULL DEFAULT '',
            decided_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            final_priority TEXT CHECK(final_priority IN ('low', 'medium', 'high', 'urgent')),
            final_assignee_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            outcome TEXT NOT NULL DEFAULT 'open' CHECK(outcome IN ('open', 'done', 'cancelled')),
            completed_at DATETIME,
            outcome_updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(source_type, source_id)
        );
        CREATE INDEX IF NOT EXISTS idx_ai_feedback_decided_at
            ON ai_feedback_events(decided_at);
        CREATE INDEX IF NOT EXISTS idx_ai_feedback_task
            ON ai_feedback_events(task_id);
        CREATE INDEX IF NOT EXISTS idx_ai_feedback_assignee
            ON ai_feedback_events(suggested_assignee_id, decision, outcome);"
    )
}

fn ensure_feishu_report_schema(conn: &Connection) -> rusqlite::Result<()> {
    ensure_column(conn, "ai_triage_runs", "report_date", "TEXT")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS feishu_report_deliveries (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            report_date TEXT NOT NULL,
            run_id INTEGER NOT NULL REFERENCES ai_triage_runs(id) ON DELETE CASCADE,
            recipient_type TEXT NOT NULL CHECK(recipient_type IN ('open_id', 'chat_id')),
            recipient_id TEXT NOT NULL,
            idempotency_key TEXT NOT NULL UNIQUE,
            payload_json TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending'
                CHECK(status IN ('pending', 'sent', 'failed')),
            attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
            next_attempt_at INTEGER NOT NULL DEFAULT 0,
            last_error TEXT,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            sent_at DATETIME,
            UNIQUE(report_date, run_id, recipient_type, recipient_id)
        );
        CREATE INDEX IF NOT EXISTS idx_feishu_report_due
            ON feishu_report_deliveries(status, next_attempt_at);
        CREATE INDEX IF NOT EXISTS idx_feishu_report_run
            ON feishu_report_deliveries(run_id);",
    )
}

fn ensure_resources_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS resources (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 200),
            resource_type TEXT NOT NULL DEFAULT 'server'
                CHECK(resource_type IN ('server', 'container', 'service', 'network', 'storage')),
            os TEXT NOT NULL DEFAULT '',
            os_version TEXT NOT NULL DEFAULT '',
            kernel TEXT NOT NULL DEFAULT '',
            arch TEXT NOT NULL DEFAULT '',
            public_ip TEXT NOT NULL DEFAULT '',
            private_ip TEXT NOT NULL DEFAULT '',
            ssh_port INTEGER NOT NULL DEFAULT 22,
            cpu TEXT NOT NULL DEFAULT '',
            memory_gb REAL,
            disk_gb REAL,
            status TEXT NOT NULL DEFAULT 'active'
                CHECK(status IN ('active', 'inactive', 'maintenance', 'decommissioned')),
            provider TEXT NOT NULL DEFAULT '',
            region TEXT NOT NULL DEFAULT '',
            role TEXT NOT NULL DEFAULT '',
            notes TEXT NOT NULL DEFAULT '',
            created_by_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_resources_status ON resources(status);
        CREATE INDEX IF NOT EXISTS idx_resources_type ON resources(resource_type);",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_ai_investigation_upgrade_adds_guidance_and_outputs() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('ai')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'investigate me')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch(
            "DROP TABLE task_ai_outputs;
             ALTER TABLE tasks DROP COLUMN ai_guidance;
             PRAGMA user_version = 13",
        )
        .unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        let has_guidance: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name = 'ai_guidance'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_guidance, 1);

        conn.execute(
            "UPDATE tasks SET ai_guidance='focus on the parser module' WHERE id=?1",
            [task_id],
        )
        .unwrap();
        let guidance: String = conn
            .query_row("SELECT ai_guidance FROM tasks WHERE id=?1", [task_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(guidance, "focus on the parser module");

        conn.execute(
            "INSERT INTO task_ai_outputs (task_id, user_id, kind, status, guidance, steps_total, steps_used)
             VALUES (?1, NULL, 'investigation', 'ok', 'focus', 10, 4)",
            [task_id],
        )
        .unwrap();
        let output_id: i64 = conn.last_insert_rowid();
        conn.execute("DELETE FROM tasks WHERE id=?1", [task_id]).unwrap();
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_ai_outputs WHERE id=?1",
                [output_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "outputs must cascade with their task");
    }

    #[test]
    fn task_guidance_history_upgrade_creates_edit_log() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('ai')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'history me')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch(
            "DROP TABLE task_guidance_edits;
             PRAGMA user_version = 14",
        )
        .unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        conn.execute(
            "INSERT INTO task_guidance_edits (task_id, user_id, content) VALUES (?1, NULL, 'first draft')",
            [task_id],
        )
        .unwrap();
        let edit_id = conn.last_insert_rowid();
        conn.execute("DELETE FROM tasks WHERE id=?1", [task_id]).unwrap();
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_guidance_edits WHERE id=?1",
                [edit_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "guidance edits must cascade with their task");
    }

    #[test]
    fn github_issue_comment_upgrade_creates_cache_table() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('gh')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'has comments')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch(
            "DROP TABLE github_issue_comments;
             ALTER TABLE tasks DROP COLUMN github_comments_total;
             ALTER TABLE tasks DROP COLUMN github_comments_synced_at;
             PRAGMA user_version = 18",
        )
        .unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        assert!(has_column(&conn, "tasks", "github_comments_total").unwrap());
        assert!(has_column(&conn, "tasks", "github_comments_synced_at").unwrap());
        conn.execute(
            "INSERT INTO github_issue_comments (task_id, github_comment_id, author, body)
             VALUES (?1, 9001, 'reporter', 'still broken')",
            [task_id],
        )
        .unwrap();
        let comment_id = conn.last_insert_rowid();
        conn.execute("DELETE FROM tasks WHERE id=?1", [task_id])
            .unwrap();
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM github_issue_comments WHERE id=?1",
                [comment_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "issue comments must cascade with their task");
    }

    #[test]
    fn fresh_migration_is_repeatable_and_preserves_admin() {
        let mut conn = Connection::open_in_memory().unwrap();
        let first = initialize(&mut conn).unwrap();

        let second = initialize(&mut conn).unwrap();
        let admin_count = conn
            .query_row(
                "SELECT COUNT(*) FROM users WHERE username = 'admin'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();

        assert!(first.created_default_admin);
        assert_eq!(first.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(!second.created_default_admin);
        assert_eq!(second.schema_version, first.schema_version);
        assert_eq!(second.user_count, first.user_count);
        assert_eq!(admin_count, 1);
    }

    #[test]
    fn github_login_mapping_upgrade_is_repeatable_and_unique() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute_batch(
            "DROP INDEX idx_users_github_login;
             ALTER TABLE users DROP COLUMN github_login;
             PRAGMA user_version = 11",
        )
        .unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        assert!(has_column(&conn, "users", "github_login").unwrap());
        conn.execute(
            "UPDATE users SET github_login = 'TSTC123' WHERE username = 'admin'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role)
             VALUES ('mapped', 'x', 'Mapped', 'user')",
            [],
        )
        .unwrap();
        let duplicate = conn.execute(
            "UPDATE users SET github_login = 'tstc123' WHERE username = 'mapped'",
            [],
        );
        assert!(duplicate.is_err(), "logins must be unique ignoring case");
        conn.execute(
            "UPDATE users SET github_login = NULL WHERE username = 'admin'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE users SET github_login = 'tstc123' WHERE username = 'mapped'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, github_login)
             VALUES ('empty', 'x', 'Empty', 'user', '')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn profile_analysis_upgrade_is_repeatable_and_cascades() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role)
             VALUES ('analyzed', 'x', 'Analyzed', 'user')",
            [],
        )
        .unwrap();
        let user_id = conn.last_insert_rowid();
        conn.execute_batch("DROP TABLE developer_profile_analyses; PRAGMA user_version = 12")
            .unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        assert!(has_table(&conn, "developer_profile_analyses").unwrap());
        conn.execute(
            "INSERT INTO developer_profile_analyses (user_id, github_login, skills_json, notes)
             VALUES (?1, 'tester', '[\"Rust\"]', 'summary')",
            [user_id],
        )
        .unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM developer_profile_analyses WHERE user_id=?1",
                [user_id],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        conn.execute("DELETE FROM users WHERE id=?1", [user_id])
            .unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM developer_profile_analyses",
                [],
                |row| { row.get::<_, i64>(0) }
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn issue_intelligence_upgrade_is_repeatable_and_preserves_tasks() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('intelligence')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'keep')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch("PRAGMA user_version = 6").unwrap();
        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();
        let title: String = conn
            .query_row("SELECT title FROM tasks WHERE id=?1", [task_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(title, "keep");
        assert!(has_table(&conn, "ai_providers").unwrap());
        assert!(has_table(&conn, "github_issue_context").unwrap());
        assert!(has_table(&conn, "ai_issue_analyses").unwrap());
        assert!(has_table(&conn, "ai_issue_clusters").unwrap());
        assert!(has_table(&conn, "ai_analysis_reports").unwrap());
    }

    #[test]
    fn developer_matching_upgrade_is_repeatable_and_preserves_tasks() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('matching')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'keep')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch("PRAGMA user_version = 7").unwrap();
        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();
        let title: String = conn
            .query_row("SELECT title FROM tasks WHERE id=?1", [task_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(title, "keep");
        assert!(has_table(&conn, "developer_profiles").unwrap());
        assert!(has_table(&conn, "assignment_suggestions").unwrap());
    }

    #[test]
    fn feedback_upgrade_is_repeatable_and_preserves_tasks() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('feedback')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'keep')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch("DROP TABLE ai_feedback_events; PRAGMA user_version = 8")
            .unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        let title: String = conn
            .query_row("SELECT title FROM tasks WHERE id=?1", [task_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(title, "keep");
        assert!(has_table(&conn, "ai_feedback_events").unwrap());
        conn.execute(
            "INSERT INTO ai_feedback_events (source_type,source_id,task_id,suggested_priority,decision,final_priority)
             VALUES ('issue',1,?1,'high','accepted','high')",
            [task_id],
        )
        .unwrap();
        let duplicate = conn.execute(
            "INSERT INTO ai_feedback_events (source_type,source_id,task_id,decision)
             VALUES ('issue',1,?1,'accepted')",
            [task_id],
        );
        assert!(duplicate.is_err());
    }

    #[test]
    fn feishu_report_upgrade_is_repeatable_and_deduplicates_daily_delivery() {
        use uuid::Uuid;

        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('report')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'keep')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch(
            "DROP TABLE feishu_report_deliveries;
             ALTER TABLE ai_triage_runs DROP COLUMN report_date;
             PRAGMA user_version = 9",
        )
        .unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        let has_report_date: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('ai_triage_runs') WHERE name = 'report_date'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_report_date, 1);

        let title: String = conn
            .query_row("SELECT title FROM tasks WHERE id=?1", [task_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(title, "keep");
        assert!(has_table(&conn, "feishu_report_deliveries").unwrap());
        conn.execute(
            "INSERT INTO ai_triage_runs (trigger_kind, status) VALUES ('auto', 'ok')",
            [],
        )
        .unwrap();
        let run_id = conn.last_insert_rowid();
        let insert = || {
            conn.execute(
                "INSERT INTO feishu_report_deliveries (
                    report_date, run_id, recipient_type, recipient_id,
                    idempotency_key, payload_json
                 ) VALUES ('2026-11-30', ?1, 'chat_id', 'oc_report', ?2, '{}')",
                params![run_id, Uuid::new_v4().to_string()],
            )
        };
        insert().unwrap();
        assert!(insert().is_err());
    }

    #[test]
    fn github_upgrade_keeps_existing_tasks_linkable() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('github')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'hand written')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch("PRAGMA user_version = 4").unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        let (source, repo_id): (String, Option<i64>) = conn
            .query_row(
                "SELECT source, github_repo_id FROM tasks WHERE id = ?1",
                [task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(source, "manual");
        assert_eq!(repo_id, None);

        conn.execute(
            "INSERT INTO github_connectors (name, base_url, token) VALUES ('main', 'https://api.github.com', 'secret-token')",
            [],
        )
        .unwrap();
        let connector_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO github_repos (connector_id, project_id, full_name) VALUES (?1, ?2, 'TechxArtisanStudio/Openterface_QT')",
            params![connector_id, project_id],
        )
        .unwrap();
        let repo_id = conn.last_insert_rowid();

        // The partial unique index makes a re-sync of the same issue an upsert.
        conn.execute(
            "INSERT INTO tasks (project_id, title, source, github_repo_id, github_issue_number)
             VALUES (?1, 'issue one', 'github', ?2, 7)",
            params![project_id, repo_id],
        )
        .unwrap();
        assert!(conn
            .execute(
                "INSERT INTO tasks (project_id, title, source, github_repo_id, github_issue_number)
                 VALUES (?1, 'issue one again', 'github', ?2, 7)",
                params![project_id, repo_id],
            )
            .is_err());

        // Dropping the watched repository keeps the imported tasks on their own link.
        conn.execute(
            "DELETE FROM github_connectors WHERE id = ?1",
            [connector_id],
        )
        .unwrap();
        let (repo_id, url): (Option<i64>, Option<String>) = conn
            .query_row(
                "SELECT github_repo_id, github_issue_url FROM tasks WHERE github_issue_number = 7",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(repo_id, None);
        assert_eq!(url, None);

        let runs: i64 = conn
            .query_row("SELECT COUNT(*) FROM github_sync_runs", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(runs, 0);
    }

    #[test]
    fn triage_upgrade_preserves_tasks_and_enforces_one_pending_suggestion() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('triage')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title) VALUES (?1, 'keep this task')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute_batch("PRAGMA user_version = 5").unwrap();

        initialize(&mut conn).unwrap();
        initialize(&mut conn).unwrap();

        let title: String = conn
            .query_row("SELECT title FROM tasks WHERE id = ?1", [task_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(title, "keep this task");
        assert!(has_table(&conn, "ai_triage_runs").unwrap());
        assert!(has_table(&conn, "ai_triage_suggestions").unwrap());

        conn.execute(
            "INSERT INTO ai_triage_runs (trigger_kind, status) VALUES ('manual', 'ok')",
            [],
        )
        .unwrap();
        let run_id = conn.last_insert_rowid();
        let insert_suggestion = |state: &str| {
            conn.execute(
                "INSERT INTO ai_triage_suggestions (
                    run_id, task_id, suggested_status, suggested_priority, fingerprint, state
                 ) VALUES (?1, ?2, 'in_progress', 'high', 'fingerprint', ?3)",
                params![run_id, task_id, state],
            )
        };
        insert_suggestion("pending").unwrap();
        assert!(insert_suggestion("pending").is_err());
        insert_suggestion("unchanged").unwrap();
        insert_suggestion("rejected").unwrap();
        assert!(insert_suggestion("pending").is_err());
        conn.execute(
            "UPDATE ai_triage_suggestions SET state = 'superseded' WHERE state = 'pending'",
            [],
        )
        .unwrap();
        insert_suggestion("pending").unwrap();
    }

    #[test]
    fn feishu_members_are_backfilled_when_upgrading() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();

        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, feishu_open_id)
             VALUES ('feishuQA', 'hash', '飞书QA', 'user', 'ou_backfill')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('legacy')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute("DELETE FROM project_members", []).unwrap();
        conn.execute_batch("PRAGMA user_version = 3").unwrap();

        initialize(&mut conn).unwrap();

        let member_count = conn
            .query_row(
                "SELECT COUNT(*) FROM project_members WHERE project_id = ?1 AND role = 'member'",
                [project_id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(member_count, 1);

        conn.execute_batch("PRAGMA user_version = 3").unwrap();
        initialize(&mut conn).unwrap();
        let member_count_after_second_run = conn
            .query_row(
                "SELECT COUNT(*) FROM project_members WHERE project_id = ?1",
                [project_id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(member_count_after_second_run, 1);
    }

    #[test]
    fn upgrades_old_schema_without_losing_articles() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE users (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                username TEXT UNIQUE NOT NULL,
                password_hash TEXT NOT NULL,
                display_name TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'user',
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            CREATE TABLE articles (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL,
                content TEXT NOT NULL,
                author TEXT,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO articles (title, content, author) VALUES ('old', 'kept', 'tester');",
        )
        .unwrap();

        initialize(&mut conn).unwrap();

        let content: String = conn
            .query_row(
                "SELECT content FROM articles WHERE title = 'old'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(content, "kept");
        assert!(has_table(&conn, "tasks").unwrap());
        assert!(has_table(&conn, "project_members").unwrap());
    }

    #[test]
    fn task_constraints_reject_invalid_values() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO projects (name) VALUES ('constraint project')",
            [],
        )
        .unwrap();
        let project_id = conn.last_insert_rowid();

        assert!(conn
            .execute(
                "INSERT INTO tasks (project_id, title, status) VALUES (?1, 'task', 'not-a-status')",
                [project_id]
            )
            .is_err());
        assert!(conn
            .execute(
                "INSERT INTO tasks (project_id, title, priority) VALUES (?1, 'task', 'not-a-priority')",
                [project_id]
            )
            .is_err());
        assert!(conn
            .execute(
                "INSERT INTO tasks (project_id, title) VALUES (?1, '   ')",
                [project_id]
            )
            .is_err());
        assert!(conn
            .execute(
                "INSERT INTO tasks (project_id, title, due_date) VALUES (?1, 'task', '2026-11-27 00:00:00')",
                [project_id]
            )
            .is_err());

        conn.execute(
            "INSERT INTO tasks (project_id, title, due_date) VALUES (?1, 'valid', '2026-11-27')",
            [project_id],
        )
        .unwrap();
    }

    #[test]
    fn deleting_user_preserves_tasks_and_clears_references() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('retention')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role) VALUES ('worker', 'x', 'Worker', 'user')",
            [],
        )
        .unwrap();
        let user_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO project_members (project_id, user_id, role) VALUES (?1, ?2, 'member')",
            params![project_id, user_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, assignee_id, created_by_id, created_by_name) VALUES (?1, 'retain', ?2, ?2, 'Worker')",
            params![project_id, user_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO task_comments (task_id, author_id, author_name, content) VALUES (?1, ?2, 'Worker', 'kept')",
            params![task_id, user_id],
        )
        .unwrap();

        conn.execute("DELETE FROM users WHERE id = ?1", [user_id])
            .unwrap();

        let (assignee_id, created_by_id): (Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT assignee_id, created_by_id FROM tasks WHERE id = ?1",
                [task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let author_id: Option<i64> = conn
            .query_row(
                "SELECT author_id FROM task_comments WHERE task_id = ?1",
                [task_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(assignee_id, None);
        assert_eq!(created_by_id, None);
        assert_eq!(author_id, None);
    }

    #[test]
    fn project_owner_backfill_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('backfilled')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();

        ensure_task_management_schema(&conn).unwrap();
        ensure_task_management_schema(&conn).unwrap();

        let owners: Vec<i64> = conn
            .prepare(
                "SELECT user_id FROM project_members WHERE project_id = ?1 AND role = 'owner' ORDER BY user_id",
            )
            .unwrap()
            .query_map([project_id], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(owners.len(), 1);
    }
}
