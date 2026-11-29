use bcrypt::{hash, DEFAULT_COST};
use rusqlite::{params, Connection, OptionalExtension};

const CURRENT_SCHEMA_VERSION: i64 = 6;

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

#[cfg(test)]
mod tests {
    use super::*;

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
        conn.execute_batch("PRAGMA user_version = 4")
            .unwrap();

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
        conn.execute("DELETE FROM github_connectors WHERE id = ?1", [connector_id])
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
            .query_row("SELECT COUNT(*) FROM github_sync_runs", [], |row| row.get(0))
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
        conn.execute("DELETE FROM project_members", [])
            .unwrap();
        conn.execute_batch("PRAGMA user_version = 3")
            .unwrap();

        initialize(&mut conn).unwrap();

        let member_count = conn
            .query_row(
                "SELECT COUNT(*) FROM project_members WHERE project_id = ?1 AND role = 'member'",
                [project_id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(member_count, 1);

        conn.execute_batch("PRAGMA user_version = 3")
            .unwrap();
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
