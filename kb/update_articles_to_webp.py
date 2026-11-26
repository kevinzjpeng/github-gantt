#!/usr/bin/env python3
"""Update article content to use WebP image extensions."""

import sqlite3
import re

DB_PATH = "kb.db"

def update_articles_to_webp():
    """Update all article content to use .webp extensions for images."""
    conn = sqlite3.connect(DB_PATH)
    cursor = conn.cursor()

    # Get all articles
    cursor.execute("SELECT id, content FROM articles")
    articles = cursor.fetchall()

    print(f"Found {len(articles)} articles to update")

    updated = 0

    for article_id, content in articles:
        if not content:
            continue

        original_content = content

        # Replace image extensions in markdown syntax
        # Pattern: ![alt](path/to/image.ext)
        def replace_image_ext(match):
            alt = match.group(1)
            path = match.group(2)
            # Replace common image extensions with .webp
            if path.endswith(('.jpg', '.jpeg', '.png', '.gif')):
                path = re.sub(r'\.(jpg|jpeg|png|gif)$', '.webp', path, flags=re.IGNORECASE)
            return f'![{alt}]({path})'

        # Update markdown image syntax
        content = re.sub(r'!\[([^\]]*)\]\(([^)]+)\)', replace_image_ext, content)

        # Also update HTML img tags
        def replace_img_src(match):
            full_match = match.group(0)
            src = match.group(1)
            if src.endswith(('.jpg', '.jpeg', '.png', '.gif')):
                src = re.sub(r'\.(jpg|jpeg|png|gif)$', '.webp', src, flags=re.IGNORECASE)
                full_match = full_match.replace(match.group(1), src)
            return full_match

        content = re.sub(r'<img[^>]+src="([^"]+)"[^>]*>', replace_img_src, content)

        if content != original_content:
            cursor.execute(
                "UPDATE articles SET content = ? WHERE id = ?",
                (content, article_id)
            )
            updated += 1
            print(f"Updated article {article_id}")

    conn.commit()
    conn.close()

    print(f"\nUpdate complete:")
    print(f"  Updated: {updated}")
    print(f"  Skipped: {len(articles) - updated}")

if __name__ == "__main__":
    update_articles_to_webp()