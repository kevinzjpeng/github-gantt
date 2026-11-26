use rusqlite::Connection;

fn main() {
    let conn = Connection::open("kb.db").unwrap();
    let mut stmt = conn.prepare("SELECT id, username, display_name, feishu_open_id, avatar_url FROM users ORDER BY id").unwrap();
    let users = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    }).unwrap();

    for user in users {
        let (id, username, display_name, feishu_open_id, avatar_url) = user.unwrap();
        println!("ID: {}, Username: {}, Display: {}, Feishu: {:?}, Avatar: {:?}", id, username, display_name, feishu_open_id, avatar_url);
    }
}