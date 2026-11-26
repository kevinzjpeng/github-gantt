#!/usr/bin/env python3
import sqlite3
import subprocess
import re
from html import unescape

def convert_html_to_markdown(content):
    """Convert HTML content to markdown-like format."""
    content = re.sub(r'<h1>(.*?)</h1>', r'# \1', content)
    content = re.sub(r'<h2>(.*?)</h2>', r'## \1', content)
    content = re.sub(r'<h3>(.*?)</h3>', r'### \1', content)
    content = re.sub(r'<p>(.*?)</p>', r'\1\n', content)
    content = re.sub(r'<br\s*/?>', '\n', content)
    content = re.sub(r'<strong>(.*?)</strong>', r'**\1**', content)
    content = re.sub(r'<em>(.*?)</em>', r'*\1*', content)
    content = re.sub(r'<code>(.*?)</code>', r'`\1`', content)
    content = re.sub(r'<pre>(.*?)</pre>', r'```\n\1\n```', content, flags=re.DOTALL)
    content = re.sub(r'<blockquote>(.*?)</blockquote>', r'> \1', content, flags=re.DOTALL)
    content = re.sub(r'<a href="(.*?)">(.*?)</a>', r'[\2](\1)', content)
    content = re.sub(r'<img src="(.*?)"[^>]*>', r'![Image](\1)', content)
    content = re.sub(r'<ul>(.*?)</ul>', r'\1', content, flags=re.DOTALL)
    content = re.sub(r'<ol>(.*?)</ol>', r'\1', content, flags=re.DOTALL)
    content = re.sub(r'<li>(.*?)</li>', r'- \1\n', content)
    content = re.sub(r'<[^>]+>', '', content)
    content = unescape(content)
    content = re.sub(r'\n{3,}', '\n\n', content)
    return content.strip()

def mysql_query(sql):
    cmd = 'ssh bbot@expense.techxartisan.com "docker exec wordpress-db-1 mysql -u dbuser -pAsdfzxcv88 wordpress --default-character-set=utf8mb4 --batch --raw -N -e \\"' + sql + '\\" 2>/dev/null"'
    result = subprocess.run(cmd, shell=True, capture_output=True)
    return result.stdout.decode("utf-8", errors="replace")

def import_full_content(db_path):
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    cursor.execute("DELETE FROM articles")
    print("Cleared existing articles")

    # Get all posts
    sql = "SELECT p.ID, p.post_title, p.post_content, p.post_author, u.display_name, DATE_FORMAT(p.post_date, '%Y-%m-%d') FROM wp_posts p LEFT JOIN wp_users u ON p.post_author = u.ID WHERE p.post_status='publish' AND p.post_type IN ('post', 'page') ORDER BY p.post_date DESC;"

    data = mysql_query(sql)
    lines = data.strip().split('\n')

    count = 0
    for line in lines:
        parts = line.split('\t', 5)
        if len(parts) < 6:
            continue

        post_id, title, content, author_id, author_name, date = parts
        markdown_content = convert_html_to_markdown(content)

        cursor.execute(
            "INSERT INTO articles (id, title, content, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            (post_id, title, markdown_content, author_name, date, date)
        )
        count += 1
        print(f"Imported: {title} (作者: {author_name}, 内容长度: {len(markdown_content)})")

    conn.commit()
    conn.close()
    print(f"Import complete! Total: {count} articles")

if __name__ == '__main__':
    db_path = '/Users/pengtianyu/projects/management/kb/kb.db'
    import_full_content(db_path)
