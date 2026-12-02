#!/usr/bin/env python3
"""
Convert all existing images to webp format and update article references
"""

import os
import sqlite3
import re
from pathlib import Path
from PIL import Image
import shutil

DB_PATH = "kb.db"
MEDIA_DIR = "static/media"

def convert_image_to_webp(img_path):
    """Convert image to webp format and return new path"""
    path = Path(img_path)

    # Skip if already webp
    if path.suffix.lower() == '.webp':
        return None, None

    # Generate new path
    new_path = path.with_suffix('.webp')

    try:
        # Open and convert image
        with Image.open(path) as img:
            # Handle RGBA/P mode by converting to RGB
            if img.mode in ('RGBA', 'P'):
                img = img.convert('RGB')

            # Save as webp
            img.save(new_path, 'WEBP', quality=85)

        # Get file sizes
        old_size = path.stat().st_size
        new_size = new_path.stat().st_size

        print(f"  ✓ Converted: {path.name} -> {new_path.name}")
        print(f"    Size: {old_size} -> {new_size} bytes")

        return str(new_path), new_size

    except Exception as e:
        print(f"  ✗ Failed to convert {path.name}: {e}")
        return None, None


def update_media_database(conn, old_path, new_path, new_size):
    """Update media table with new webp path"""
    cursor = conn.cursor()

    # Extract relative path for database
    old_rel = old_path.replace(MEDIA_DIR + '/', '')
    new_rel = new_path.replace(MEDIA_DIR + '/', '')

    # Update media table
    cursor.execute(
        "UPDATE media SET path = ?, size = ? WHERE path = ?",
        (new_rel, new_size, old_rel)
    )

    conn.commit()
    return cursor.rowcount > 0


def update_article_images(conn, old_url, new_url):
    """Update image URLs in all articles"""
    cursor = conn.cursor()

    # Get all articles
    cursor.execute("SELECT id, content FROM articles")
    articles = cursor.fetchall()

    updated_count = 0

    for article_id, content in articles:
        if old_url in content:
            # Replace old URL with new URL
            new_content = content.replace(old_url, new_url)

            # Update article
            cursor.execute(
                "UPDATE articles SET content = ? WHERE id = ?",
                (new_content, article_id)
            )
            updated_count += 1

    conn.commit()
    return updated_count


def main():
    print("=== Converting images to webp format ===\n")

    # Check if media directory exists
    if not os.path.exists(MEDIA_DIR):
        print(f"Media directory not found: {MEDIA_DIR}")
        return

    # Connect to database
    conn = sqlite3.connect(DB_PATH)
    cursor = conn.cursor()

    # Get all media records
    cursor.execute("SELECT id, path, name FROM media WHERE media_type = 'image'")
    media_records = cursor.fetchall()

    print(f"Found {len(media_records)} image records in database\n")

    converted_count = 0
    updated_articles_count = 0

    for media_id, path, name in media_records:
        full_path = os.path.join(MEDIA_DIR, path, name)

        if not os.path.exists(full_path):
            print(f"⚠ File not found: {full_path}")
            continue

        # Convert image
        new_path, new_size = convert_image_to_webp(full_path)

        if new_path:
            # Update database
            if update_media_database(conn, full_path, new_path, new_size):
                converted_count += 1

                # Generate old and new URLs
                old_url = f"/media/{path}/{name}"
                new_name = Path(new_path).name
                new_url = f"/media/{path}/{new_name}"

                # Update articles
                articles_updated = update_article_images(conn, old_url, new_url)
                updated_articles_count += articles_updated

                if articles_updated > 0:
                    print(f"  📝 Updated {articles_updated} article(s)")

                # Remove old file
                try:
                    os.remove(full_path)
                    print(f"  🗑  Removed old file: {Path(full_path).name}")
                except Exception as e:
                    print(f"  ⚠ Failed to remove old file: {e}")

                print()

    print(f"\n=== Summary ===")
    print(f"Converted images: {converted_count}")
    print(f"Updated articles: {updated_articles_count}")

    conn.close()


if __name__ == "__main__":
    main()
