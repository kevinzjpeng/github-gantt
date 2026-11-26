#!/usr/bin/env python3
import csv
import sqlite3
import os
import re
from html import unescape

def extract_content_from_html(html_file):
    """Extract content from WordPress export HTML file."""
    try:
        with open(html_file, 'r', encoding='utf-8') as f:
            html = f.read()

        # Extract content from <div class="content">
        content_match = re.search(r'<div class="content">(.*?)</div>\s*</article>', html, re.DOTALL)
        if content_match:
            content = content_match.group(1).strip()
        else:
            # Fallback: try to get content between article tags
            content_match = re.search(r'<article>.*?<div class="meta">.*?</div>\s*(.*?)</article>', html, re.DOTALL)
            content = content_match.group(1).strip() if content_match else ""

        # Convert HTML to markdown-like format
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
        content = re.sub(r'\n{3,}', '\n\n', content)

        return content.strip()
    except Exception as e:
        print(f"Error extracting content: {e}")
        return ""

def import_with_content(db_path, posts_dir, pages_dir, tsv_path):
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    # Clear existing data
    cursor.execute("DELETE FROM articles")
    print("Cleared existing articles")

    # Read TSV for author info
    posts_data = {}
    with open(tsv_path, 'r', encoding='utf-8') as f:
        reader = csv.reader(f, delimiter='\t')
        for row in reader:
            if len(row) >= 5:
                post_id, title, author_id, author_name, date = row[0], row[1], row[2], row[3], row[4]
                posts_data[post_id] = {
                    'title': title,
                    'author': author_name,
                    'date': date[:10]
                }

    # Import from posts directory
    for filename in os.listdir(posts_dir):
        if not filename.endswith('.html'):
            continue

        # Extract post ID from filename (e.g., "1-如何使用gitlab.html")
        post_id = filename.split('-')[0]

        if post_id not in posts_data:
            continue

        data = posts_data[post_id]
        html_file = os.path.join(posts_dir, filename)
        content = extract_content_from_html(html_file)

        cursor.execute(
            "INSERT INTO articles (id, title, content, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            (post_id, data['title'], content, data['author'], data['date'], data['date'])
        )
        print(f"Imported: {data['title']} (作者: {data['author']}, 内容长度: {len(content)})")

    # Import from pages directory
    for filename in os.listdir(pages_dir):
        if not filename.endswith('.html'):
            continue

        page_id = filename.split('-')[0]

        if page_id not in posts_data:
            continue

        data = posts_data[page_id]
        html_file = os.path.join(pages_dir, filename)
        content = extract_content_from_html(html_file)

        cursor.execute(
            "INSERT INTO articles (id, title, content, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            (page_id, data['title'], content, data['author'], data['date'], data['date'])
        )
        print(f"Imported: {data['title']} (作者: {data['author']}, 内容长度: {len(content)})")

    conn.commit()
    conn.close()
    print("Import complete!")

if __name__ == '__main__':
    db_path = '/Users/pengtianyu/projects/management/kb/kb.db'
    posts_dir = '/Users/pengtianyu/projects/management/kb/data/posts'
    pages_dir = '/Users/pengtianyu/projects/management/kb/data/pages'
    tsv_path = '/tmp/wp_posts_with_authors.tsv'
    import_with_content(db_path, posts_dir, pages_dir, tsv_path)
