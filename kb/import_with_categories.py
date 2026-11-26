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

def import_from_json(db_path, json_path, categories_path):
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    # Create categories table
    cursor.execute("""
        CREATE TABLE IF NOT EXISTS categories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL
        )
    """)

    # Create article_categories junction table
    cursor.execute("""
        CREATE TABLE IF NOT EXISTS article_categories (
            article_id INTEGER,
            category_id INTEGER,
            PRIMARY KEY (article_id, category_id),
            FOREIGN KEY (article_id) REFERENCES articles(id),
            FOREIGN KEY (category_id) REFERENCES categories(id)
        )
    """)

    # Create tags table
    cursor.execute("""
        CREATE TABLE IF NOT EXISTS tags (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL
        )
    """)

    # Create article_tags junction table
    cursor.execute("""
        CREATE TABLE IF NOT EXISTS article_tags (
            article_id INTEGER,
            tag_id INTEGER,
            PRIMARY KEY (article_id, tag_id),
            FOREIGN KEY (article_id) REFERENCES articles(id),
            FOREIGN KEY (tag_id) REFERENCES tags(id)
        )
    """)

    cursor.execute("DELETE FROM articles")
    cursor.execute("DELETE FROM article_categories")
    cursor.execute("DELETE FROM article_tags")
    print("Cleared existing articles and relationships")

    # Load categories mapping
    with open(categories_path, 'r', encoding='utf-8') as f:
        post_categories = json.load(f)

    # Load articles
    with open(json_path, 'r', encoding='utf-8') as f:
        articles = json.load(f)

    count = 0
    for article in articles:
        title = article['title']
        content = article['content']
        author = article['author']
        date = article['date']
        post_id = article['id']

        markdown_content = convert_html_to_markdown(content)

        cursor.execute(
            "INSERT INTO articles (id, title, content, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            (post_id, title, markdown_content, author, date, date)
        )

        # Add categories
        if post_id in post_categories:
            for cat_name in post_categories[post_id].get('categories', []):
                # Get or create category
                cursor.execute("SELECT id FROM categories WHERE name = ?", (cat_name,))
                row = cursor.fetchone()
                if row:
                    cat_id = row[0]
                else:
                    cursor.execute("INSERT INTO categories (name) VALUES (?)", (cat_name,))
                    cat_id = cursor.lastrowid

                cursor.execute(
                    "INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)",
                    (post_id, cat_id)
                )

            # Add tags
            for tag_name in post_categories[post_id].get('tags', []):
                # Get or create tag
                cursor.execute("SELECT id FROM tags WHERE name = ?", (tag_name,))
                row = cursor.fetchone()
                if row:
                    tag_id = row[0]
                else:
                    cursor.execute("INSERT INTO tags (name) VALUES (?)", (tag_name,))
                    tag_id = cursor.lastrowid

                cursor.execute(
                    "INSERT OR IGNORE INTO article_tags (article_id, tag_id) VALUES (?, ?)",
                    (post_id, tag_id)
                )

        count += 1
        print(f"Imported: {title} (作者: {author}, 内容长度: {len(markdown_content)})")

    conn.commit()

    # Print summary
    cursor.execute("SELECT COUNT(*) FROM categories")
    cat_count = cursor.fetchone()[0]
    cursor.execute("SELECT COUNT(*) FROM tags")
    tag_count = cursor.fetchone()[0]
    cursor.execute("SELECT COUNT(*) FROM article_categories")
    ac_count = cursor.fetchone()[0]

    conn.close()
    print(f"\nImport complete!")
    print(f"  Articles: {count}")
    print(f"  Categories: {cat_count}")
    print(f"  Tags: {tag_count}")
    print(f"  Article-Category relationships: {ac_count}")

if __name__ == '__main__':
    db_path = '/Users/pengtianyu/projects/management/kb/kb.db'
    json_path = '/tmp/kb_export.json'
    categories_path = '/tmp/post_categories.json'
    import_from_json(db_path, json_path, categories_path)
