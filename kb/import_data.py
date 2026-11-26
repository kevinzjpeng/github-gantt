#!/usr/bin/env python3
import os
import re
import sqlite3
from html import unescape

def extract_article_content(html):
    """Extract title, date, and content from WordPress export HTML."""
    # Extract title from <h1>
    title_match = re.search(r'<h1>(.*?)</h1>', html)
    title = unescape(title_match.group(1)) if title_match else "无标题"

    # Extract date from meta
    date_match = re.search(r'<div class="meta">📅\s*(.*?)</div>', html)
    date = date_match.group(1).strip() if date_match else "2023-01-01"

    # Extract content from <div class="content">
    content_match = re.search(r'<div class="content">(.*?)</div>\s*</article>', html, re.DOTALL)
    if content_match:
        content = content_match.group(1).strip()
    else:
        # Fallback: get everything between article tags
        content_match = re.search(r'<article>.*?<h1>.*?</h1>.*?<div class="meta">.*?</div>\s*(.*?)</article>', html, re.DOTALL)
        content = content_match.group(1).strip() if content_match else html

    # Convert HTML to markdown-like format for better KB display
    # Replace common HTML tags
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
    content = re.sub(r'<[^>]+>', '', content)  # Remove remaining tags
    content = unescape(content)
    content = re.sub(r'\n{3,}', '\n\n', content)  # Normalize newlines

    return title, date, content.strip()

def import_directory(db_path, directory, type_name):
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    for filename in sorted(os.listdir(directory)):
        if not filename.endswith('.html'):
            continue

        filepath = os.path.join(directory, filename)
        with open(filepath, 'r', encoding='utf-8') as f:
            html = f.read()

        title, date, content = extract_article_content(html)

        # Use file modification time as fallback
        cursor.execute(
            "INSERT INTO articles (title, content, created_at, updated_at) VALUES (?, ?, ?, ?)",
            (title, content, date, date)
        )
        print(f"Imported: {title} ({date})")

    conn.commit()
    conn.close()

if __name__ == '__main__':
    db_path = '/Users/pengtianyu/projects/management/kb/kb.db'
    import_directory(db_path, '/Users/pengtianyu/projects/management/kb/data/posts', 'posts')
    import_directory(db_path, '/Users/pengtianyu/projects/management/kb/data/pages', 'pages')
    print("Import complete!")