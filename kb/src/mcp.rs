use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct McpState {
    db: Arc<Mutex<Connection>>,
}

// MCP Protocol types
#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    id: Option<Value>,
    method: String,
    params: Option<Value>,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: String,
    id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

fn success_response(id: Option<Value>, result: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result),
        error: None,
    }
}

fn error_response(id: Option<Value>, code: i32, message: String) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message,
            data: None,
        }),
    }
}

fn get_db() -> Connection {
    let db_path = std::env::var("KB_DB_PATH").unwrap_or_else(|_| "kb.db".to_string());
    Connection::open(&db_path).expect("Failed to open database")
}

fn handle_initialize(_params: Option<Value>) -> Value {
    json!({
        "protocolVersion": "2024-11-05",
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "kb-mcp",
            "version": "0.1.0"
        }
    })
}

fn handle_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "list_articles",
                "description": "List all articles in the knowledge base",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "limit": {
                            "type": "number",
                            "description": "Maximum number of articles to return (default: 20)"
                        },
                        "offset": {
                            "type": "number",
                            "description": "Offset for pagination (default: 0)"
                        }
                    }
                }
            },
            {
                "name": "get_article",
                "description": "Get a single article by ID",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "number",
                            "description": "Article ID"
                        }
                    },
                    "required": ["id"]
                }
            },
            {
                "name": "create_article",
                "description": "Create a new article in the knowledge base",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "title": {
                            "type": "string",
                            "description": "Article title"
                        },
                        "content": {
                            "type": "string",
                            "description": "Article content in Markdown format"
                        },
                        "author": {
                            "type": "string",
                            "description": "Author name"
                        },
                        "categories": {
                            "type": "string",
                            "description": "Comma-separated list of categories"
                        }
                    },
                    "required": ["title", "content", "author"]
                }
            },
            {
                "name": "update_article",
                "description": "Update an existing article",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "number",
                            "description": "Article ID"
                        },
                        "title": {
                            "type": "string",
                            "description": "Article title"
                        },
                        "content": {
                            "type": "string",
                            "description": "Article content in Markdown format"
                        },
                        "author": {
                            "type": "string",
                            "description": "Author name"
                        },
                        "categories": {
                            "type": "string",
                            "description": "Comma-separated list of categories"
                        }
                    },
                    "required": ["id"]
                }
            },
            {
                "name": "delete_article",
                "description": "Delete an article by ID",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "number",
                            "description": "Article ID to delete"
                        }
                    },
                    "required": ["id"]
                }
            },
            {
                "name": "search_articles",
                "description": "Search articles by title or content",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Search query"
                        },
                        "limit": {
                            "type": "number",
                            "description": "Maximum number of results (default: 20)"
                        }
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "list_categories",
                "description": "List all categories in the knowledge base",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            }
        ]
    })
}

fn get_article_categories(db: &Connection, article_id: i64) -> (Vec<String>, Vec<String>) {
    let mut categories = Vec::new();
    let mut tags = Vec::new();

    if let Ok(mut stmt) = db.prepare(
        "SELECT c.name FROM categories c
         JOIN article_categories ac ON c.id = ac.category_id
         WHERE ac.article_id = ?
         ORDER BY c.name",
    ) {
        if let Ok(rows) = stmt.query_map([article_id], |row| row.get::<_, String>(0)) {
            categories = rows.filter_map(|r| r.ok()).collect();
        }
    }

    if let Ok(mut stmt) = db.prepare(
        "SELECT t.name FROM tags t
         JOIN article_tags at ON t.id = at.tag_id
         WHERE at.article_id = ?
         ORDER BY t.name",
    ) {
        if let Ok(rows) = stmt.query_map([article_id], |row| row.get::<_, String>(0)) {
            tags = rows.filter_map(|r| r.ok()).collect();
        }
    }

    (categories, tags)
}

fn extract_images_from_content(content: &str) -> Vec<String> {
    let mut images = Vec::new();
    let md_re = regex::Regex::new(r"!\[[^\]]*\]\(([^)]+)\)").unwrap();
    for cap in md_re.captures_iter(content) {
        if let Some(url) = cap.get(1) {
            images.push(url.as_str().to_string());
            if images.len() >= 3 {
                break;
            }
        }
    }
    images
}

fn article_to_json(db: &Connection, id: i64, title: &str, content: &str, author: &str, created_at: &str, updated_at: &str) -> Value {
    let (categories, tags) = get_article_categories(db, id);
    let images = extract_images_from_content(content);
    json!({
        "id": id,
        "title": title,
        "content": content,
        "author": author,
        "created_at": created_at,
        "updated_at": updated_at,
        "categories": categories,
        "tags": tags,
        "images": images,
    })
}

fn handle_tool_call(state: &McpState, name: &str, arguments: Option<Value>) -> Value {
    let db = state.db.lock().unwrap();
    let args = arguments.unwrap_or(json!({}));

    match name {
        "list_articles" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20);
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);

            let mut stmt = db.prepare(
                "SELECT id, title, content, author, created_at, updated_at
                 FROM articles ORDER BY updated_at DESC LIMIT ? OFFSET ?"
            ).unwrap();

            let articles: Vec<Value> = stmt.query_map(rusqlite::params![limit as i64, offset as i64], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            }).unwrap().filter_map(|r| r.ok()).map(|(id, title, content, author, created_at, updated_at)| {
                article_to_json(&db, id, &title, &content, &author, &created_at, &updated_at)
            }).collect();

            json!({ "articles": articles, "count": articles.len() })
        }

        "get_article" => {
            let id = match args.get("id").and_then(|v| v.as_u64()) {
                Some(id) => id as i64,
                None => return json!({ "error": "Missing required parameter: id" }),
            };

            match db.query_row(
                "SELECT id, title, content, author, created_at, updated_at FROM articles WHERE id = ?",
                [id],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                )),
            ) {
                Ok((id, title, content, author, created_at, updated_at)) => {
                    article_to_json(&db, id, &title, &content, &author, &created_at, &updated_at)
                }
                Err(_) => json!({ "error": format!("Article {} not found", id) }),
            }
        }

        "create_article" => {
            let title = match args.get("title").and_then(|v| v.as_str()) {
                Some(t) => t,
                None => return json!({ "error": "Missing required parameter: title" }),
            };
            let content = match args.get("content").and_then(|v| v.as_str()) {
                Some(c) => c,
                None => return json!({ "error": "Missing required parameter: content" }),
            };
            let author = match args.get("author").and_then(|v| v.as_str()) {
                Some(a) => a,
                None => return json!({ "error": "Missing required parameter: author" }),
            };
            let categories_str = args.get("categories").and_then(|v| v.as_str()).unwrap_or("");

            // Insert article
            db.execute(
                "INSERT INTO articles (title, content, author) VALUES (?, ?, ?)",
                (title, content, author),
            ).unwrap();

            let article_id = db.last_insert_rowid();

            // Handle categories
            if !categories_str.is_empty() {
                for cat_name in categories_str.split(',') {
                    let cat_name = cat_name.trim();
                    if cat_name.is_empty() { continue; }

                    // Get or create category
                    let cat_id: i64 = match db.query_row(
                        "SELECT id FROM categories WHERE name = ?",
                        [cat_name],
                        |row| row.get(0),
                    ) {
                        Ok(id) => id,
                        Err(_) => {
                            db.execute(
                                "INSERT INTO categories (name) VALUES (?)",
                                [cat_name],
                            ).unwrap();
                            db.last_insert_rowid()
                        }
                    };

                    let _ = db.execute(
                        "INSERT INTO article_categories (article_id, category_id) VALUES (?, ?)",
                        (article_id, cat_id),
                    );
                }
            }

            // Return the created article
            match db.query_row(
                "SELECT id, title, content, author, created_at, updated_at FROM articles WHERE id = ?",
                [article_id],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                )),
            ) {
                Ok((id, title, content, author, created_at, updated_at)) => {
                    json!({ "success": true, "article": article_to_json(&db, id, &title, &content, &author, &created_at, &updated_at) })
                }
                Err(_) => json!({ "success": true, "message": "Article created", "id": article_id }),
            }
        }

        "update_article" => {
            let id = match args.get("id").and_then(|v| v.as_u64()) {
                Some(id) => id as i64,
                None => return json!({ "error": "Missing required parameter: id" }),
            };

            // Check if article exists
            let existing: Result<(String, String, String), _> = db.query_row(
                "SELECT title, content, author FROM articles WHERE id = ?",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            );

            if existing.is_err() {
                return json!({ "error": format!("Article {} not found", id) });
            }

            let (old_title, old_content, old_author) = existing.unwrap();
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or(&old_title);
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or(&old_content);
            let author = args.get("author").and_then(|v| v.as_str()).unwrap_or(&old_author);
            let categories_str = args.get("categories").and_then(|v| v.as_str());

            // Update article
            db.execute(
                "UPDATE articles SET title = ?, content = ?, author = ? WHERE id = ?",
                (title, content, author, id),
            ).unwrap();

            // Update categories if provided
            if let Some(cats) = categories_str {
                // Remove existing categories
                let _ = db.execute("DELETE FROM article_categories WHERE article_id = ?", [id]);

                // Add new categories
                for cat_name in cats.split(',') {
                    let cat_name = cat_name.trim();
                    if cat_name.is_empty() { continue; }

                    let cat_id: i64 = match db.query_row(
                        "SELECT id FROM categories WHERE name = ?",
                        [cat_name],
                        |row| row.get(0),
                    ) {
                        Ok(id) => id,
                        Err(_) => {
                            db.execute("INSERT INTO categories (name) VALUES (?)", [cat_name]).unwrap();
                            db.last_insert_rowid()
                        }
                    };

                    let _ = db.execute(
                        "INSERT INTO article_categories (article_id, category_id) VALUES (?, ?)",
                        (id, cat_id),
                    );
                }
            }

            // Return updated article
            match db.query_row(
                "SELECT id, title, content, author, created_at, updated_at FROM articles WHERE id = ?",
                [id],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                )),
            ) {
                Ok((id, title, content, author, created_at, updated_at)) => {
                    json!({ "success": true, "article": article_to_json(&db, id, &title, &content, &author, &created_at, &updated_at) })
                }
                Err(_) => json!({ "success": true, "message": "Article updated" }),
            }
        }

        "delete_article" => {
            let id = match args.get("id").and_then(|v| v.as_u64()) {
                Some(id) => id as i64,
                None => return json!({ "error": "Missing required parameter: id" }),
            };

            // Delete related records first (foreign key constraints)
            let _ = db.execute("DELETE FROM article_categories WHERE article_id = ?", [id]);
            let _ = db.execute("DELETE FROM article_tags WHERE article_id = ?", [id]);

            let changes = db.execute("DELETE FROM articles WHERE id = ?", [id]).unwrap();
            if changes > 0 {
                json!({ "success": true, "message": format!("Article {} deleted", id) })
            } else {
                json!({ "error": format!("Article {} not found", id) })
            }
        }

        "search_articles" => {
            let query = match args.get("query").and_then(|v| v.as_str()) {
                Some(q) => q,
                None => return json!({ "error": "Missing required parameter: query" }),
            };
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20);

            let pattern = format!("%{}%", query);
            let mut stmt = db.prepare(
                "SELECT id, title, content, author, created_at, updated_at
                 FROM articles WHERE title LIKE ? OR content LIKE ?
                 ORDER BY updated_at DESC LIMIT ?"
            ).unwrap();

            let articles: Vec<Value> = stmt.query_map(rusqlite::params![pattern, pattern, limit as i64], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            }).unwrap().filter_map(|r| r.ok()).map(|(id, title, content, author, created_at, updated_at)| {
                article_to_json(&db, id, &title, &content, &author, &created_at, &updated_at)
            }).collect();

            json!({ "articles": articles, "count": articles.len() })
        }

        "list_categories" => {
            let mut stmt = db.prepare(
                "SELECT c.name, COUNT(ac.article_id) as article_count
                 FROM categories c
                 LEFT JOIN article_categories ac ON c.id = ac.category_id
                 GROUP BY c.id, c.name
                 ORDER BY c.name"
            ).unwrap();

            let categories: Vec<Value> = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                ))
            }).unwrap().filter_map(|r| r.ok()).map(|(name, count)| {
                json!({ "name": name, "article_count": count })
            }).collect();

            json!({ "categories": categories })
        }

        _ => json!({ "error": format!("Unknown tool: {}", name) }),
    }
}

fn handle_request(state: &McpState, request: JsonRpcRequest) -> JsonRpcResponse {
    match request.method.as_str() {
        "initialize" => success_response(request.id, handle_initialize(request.params)),
        "initialized" => {
            // Notification, no response needed - but we return one anyway for simplicity
            success_response(request.id, json!({}))
        }
        "tools/list" => success_response(request.id, handle_tools_list()),
        "tools/call" => {
            let params = request.params.unwrap_or(json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let arguments = params.get("arguments").cloned();
            let result = handle_tool_call(state, name, arguments);
            success_response(request.id, json!({ "content": [{ "type": "text", "text": result.to_string() }] }))
        }
        _ => error_response(request.id, -32601, format!("Method not found: {}", request.method)),
    }
}

fn main() {
    let db = get_db();
    let state = McpState {
        db: Arc::new(Mutex::new(db)),
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut stdout_lock = stdout.lock();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };

        if line.trim().is_empty() {
            continue;
        }

        let request: JsonRpcRequest = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let response = error_response(None, -32700, format!("Parse error: {}", e));
                let _ = writeln!(stdout_lock, "{}", serde_json::to_string(&response).unwrap());
                let _ = stdout_lock.flush();
                continue;
            }
        };

        let response = handle_request(&state, request);
        let _ = writeln!(stdout_lock, "{}", serde_json::to_string(&response).unwrap());
        let _ = stdout_lock.flush();
    }
}
