#!/usr/bin/env python3
import sqlite3
import json
import re
from html import unescape

def convert_html_to_markdown(content):
    """Convert HTML content to markdown-like format."""
    # Handle headings
    content = re.sub(r'<h1[^>]*>(.*?)</h1>', r'# \1\n', content, flags=re.DOTALL)
    content = re.sub(r'<h2[^>]*>(.*?)</h2>', r'## \1\n', content, flags=re.DOTALL)
    content = re.sub(r'<h3[^>]*>(.*?)</h3>', r'### \1\n', content, flags=re.DOTALL)
    content = re.sub(r'<h4[^>]*>(.*?)</h4>', r'#### \1\n', content, flags=re.DOTALL)
    content = re.sub(r'<h5[^>]*>(.*?)</h5>', r'##### \1\n', content, flags=re.DOTALL)
    content = re.sub(r'<h6[^>]*>(.*?)</h6>', r'###### \1\n', content, flags=re.DOTALL)

    # Handle paragraphs and line breaks
    content = re.sub(r'<p[^>]*>(.*?)</p>', r'\1\n\n', content, flags=re.DOTALL)
    content = re.sub(r'<br\s*/?>', '\n', content)

    # Handle text formatting
    content = re.sub(r'<strong[^>]*>(.*?)</strong>', r'**\1**', content, flags=re.DOTALL)
    content = re.sub(r'<b[^>]*>(.*?)</b>', r'**\1**', content, flags=re.DOTALL)
    content = re.sub(r'<em[^>]*>(.*?)</em>', r'*\1*', content, flags=re.DOTALL)
    content = re.sub(r'<i[^>]*>(.*?)</i>', r'*\1*', content, flags=re.DOTALL)

    # Handle code blocks
    content = re.sub(r'<pre[^>]*><code[^>]*>(.*?)</code></pre>', r'```\n\1\n```\n', content, flags=re.DOTALL)
    content = re.sub(r'<code[^>]*>(.*?)</code>', r'`\1`', content, flags=re.DOTALL)

    # Handle blockquotes
    content = re.sub(r'<blockquote[^>]*>(.*?)</blockquote>', lambda m: '\n'.join(['> ' + line for line in m.group(1).strip().split('\n')]) + '\n', content, flags=re.DOTALL)

    # Handle links and images
    content = re.sub(r'<a[^>]*href="([^"]*)"[^>]*>(.*?)</a>', r'[\2](\1)', content, flags=re.DOTALL)
    content = re.sub(r'<img[^>]*src="([^"]*)"[^>]*/?>', r'![Image](\1)', content)

    # Handle lists
    content = re.sub(r'<ul[^>]*>(.*?)</ul>', r'\1\n', content, flags=re.DOTALL)
    content = re.sub(r'<ol[^>]*>(.*?)</ol>', r'\1\n', content, flags=re.DOTALL)
    content = re.sub(r'<li[^>]*>(.*?)</li>', r'- \1\n', content, flags=re.DOTALL)

    # Remove remaining HTML tags
    content = re.sub(r'<[^>]+>', '', content)

    # Unescape HTML entities
    content = unescape(content)

    # Convert literal \n to actual newlines
    content = content.replace('\\n', '\n')

    # Normalize newlines
    content = re.sub(r'\n{3,}', '\n\n', content)

    return content.strip()

def import_from_json(db_path, json_path):
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    cursor.execute("DELETE FROM articles")
    print("Cleared existing articles")

    with open(json_path, 'r', encoding='utf-8') as f:
        articles = json.load(f)

    count = 0
    for article in articles:
        title = article['title']
        content = article['content']
        author = article['author']
        date = article['date']

        markdown_content = convert_html_to_markdown(content)

        cursor.execute(
            "INSERT INTO articles (id, title, content, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            (article['id'], title, markdown_content, author, date, date)
        )
        count += 1
        print(f"Imported: {title} (作者: {author}, 内容长度: {len(markdown_content)})")

    conn.commit()
    conn.close()
    print(f"Import complete! Total: {count} articles")

if __name__ == '__main__':
    db_path = '/Users/pengtianyu/projects/management/kb/kb.db'
    json_path = '/tmp/kb_export.json'
    import_from_json(db_path, json_path)