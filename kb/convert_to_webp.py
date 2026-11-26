#!/usr/bin/env python3
"""Convert existing images to WebP format."""

import os
import sqlite3
from pathlib import Path
from PIL import Image
import subprocess

DB_PATH = "kb.db"
MEDIA_DIR = "static/media"

def convert_to_webp(input_path, output_path, quality=85):
    """Convert image to WebP format."""
    try:
        with Image.open(input_path) as img:
            # Convert to RGB if necessary (for JPEG compatibility)
            if img.mode in ('RGBA', 'LA', 'P'):
                # Create white background
                background = Image.new('RGB', img.size, (255, 255, 255))
                if img.mode == 'P':
                    img = img.convert('RGBA')
                background.paste(img, mask=img.split()[-1] if img.mode in ('RGBA', 'LA') else None)
                img = background
            elif img.mode != 'RGB':
                img = img.convert('RGB')

            img.save(output_path, 'WEBP', quality=quality, method=6)
            return True
    except Exception as e:
        print(f"Error converting {input_path}: {e}")
        return False

def convert_all_images():
    """Convert all existing images to WebP."""
    conn = sqlite3.connect(DB_PATH)
    cursor = conn.cursor()

    cursor.execute("SELECT id, path, media_type FROM media WHERE media_type = 'image'")
    images = cursor.fetchall()

    print(f"Found {len(images)} images to convert")

    converted = 0
    skipped = 0
    failed = 0

    for media_id, rel_path, media_type in images:
        input_path = f"static/media/{rel_path}"
        if not os.path.exists(input_path):
            print(f"File not found: {input_path}")
            skipped += 1
            continue

        # Generate WebP path
        rel_path_webp = os.path.splitext(rel_path)[0] + '.webp'
        output_path = f"static/media/{rel_path_webp}"

        # Check if WebP already exists
        if os.path.exists(f"static/media/{rel_path_webp}"):
            print(f"Already exists: {rel_path_webp}")
            skipped += 1
            continue

        if convert_to_webp(f"static/media/{rel_path}", f"static/media/{rel_path_webp}"):
            # Update database
            cursor.execute(
                "UPDATE media SET path = ?, name = ? WHERE id = ?",
                (rel_path_webp, os.path.basename(rel_path_webp), media_id)
            )
            # Delete original file
            os.remove(f"static/media/{rel_path}")
            print(f"Converted: {rel_path} -> {rel_path_webp}")
            converted += 1
        else:
            failed += 1

    conn.commit()
    conn.close()

    print(f"\nConversion complete:")
    print(f"  Converted: {converted}")
    print(f"  Skipped: {skipped}")
    print(f"  Failed: {failed}")

def convert_to_webp(input_path, output_path, quality=85):
    """Convert image to WebP format."""
    try:
        with Image.open(input_path) as img:
            # Convert to RGB if necessary
            if img.mode in ('RGBA', 'LA', 'P'):
                background = Image.new('RGB', img.size, (255, 255, 255))
                if img.mode == 'P':
                    img = img.convert('RGBA')
                if img.mode in ('RGBA', 'LA'):
                    background.paste(img, mask=img.split()[-1])
                else:
                    background.paste(img)
                img = background
            elif img.mode != 'RGB':
                img = img.convert('RGB')

            img.save(output_path, 'WEBP', quality=85, method=6)
            return True
    except Exception as e:
        print(f"Error converting {input_path}: {e}")
        return False

if __name__ == "__main__":
    convert_all_images()