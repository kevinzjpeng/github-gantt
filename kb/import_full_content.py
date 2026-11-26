#!/usr/bin/env python3
import sqlite3
import re
from html import unescape

def convert_html_to_markdown(content):
    """Convert HTML content to markdown-like format."""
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
    return content.strip()

def import_full_content(db_path, tsv_path):
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    # Clear existing data
    cursor.execute("DELETE FROM articles")
    print("Cleared existing articles")

    with open(tsv_path, 'r', encoding='utf-8') as f:
        content = f.read()

    # Split by lines, but handle multi-line content
    lines = content.split('\n')
    i = 0
    count = 0

    while i < len(lines):
        line = lines[i]
        if not line.strip():
            i += 1
            continue

        # Split by tab
        parts = line.split('\t')
        if len(parts) < 6:
            i += 1
            continue

        post_id = parts[0]
        title = parts[1]

        # Content might span multiple lines, collect until we find a line that looks like a new record
        content_parts = [parts[2]]
        author_id = parts[3]
        author_name = parts[4]
        date = parts[5]

        # Check if there are more lines for this content
        i += 1
        while i < len(lines):
            next_line = lines[i]
            # If this line starts with a number and has tabs, it's a new record
            if next_line and next_line[0].isdigit() and '\t' in next_line:
                next_parts = next_line.split('\t')
                if len(next_parts) >= 6:
                    break
            content_parts.append(next_line)
            i += 1

        full_content = '\n'.join(content_parts)
        markdown_content = convert_html_to_markdown(full_content)
        date = date[:10]  # Just date part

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
    tsv_path = '/tmp/wp_full_export.tsv'
    import_full_content(db_path, tsv_path)
