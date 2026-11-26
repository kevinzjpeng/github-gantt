#!/usr/bin/env python3
"""Scan media directory and populate media table in database."""

import os
import sqlite3
from datetime import datetime

DB_PATH = "kb.db"
MEDIA_DIR = "static/media"

def get_media_type(filename):
    """Determine media type based on file extension."""
    ext = filename.lower().split('.')[-1] if '.' in filename else ''

    image_exts = {'jpg', 'jpeg', 'png', 'gif', 'webp', 'bmp', 'svg'}
    video_exts = {'mp4', 'avi', 'mov', 'wmv', 'flv', 'webm', 'mkv'}
    audio_exts = {'mp3', 'wav', 'ogg', 'flac', 'aac', 'm4a'}

    if ext in image_exts:
        return 'image'
    elif ext in video_exts:
        return 'video'
    elif ext in audio_exts:
        return 'audio'
    else:
        return 'file'

def scan_media():
    """Scan media directory and insert into database."""
    conn = sqlite3.connect(DB_PATH)
    cursor = conn.cursor()

    # Create media table if not exists
    cursor.execute("""
        CREATE TABLE IF NOT EXISTS media (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            path TEXT NOT NULL,
            size INTEGER NOT NULL,
            media_type TEXT NOT NULL,
            uploaded_at DATETIME DEFAULT CURRENT_TIMESTAMP
        )
    """)

    # Clear existing records
    cursor.execute("DELETE FROM media")

    count = 0
    for root, dirs, files in os.walk(MEDIA_DIR):
        for filename in files:
            filepath = os.path.join(root, filename)
            rel_path = os.path.relpath(filepath, MEDIA_DIR)

            try:
                size = os.path.getsize(filepath)
                media_type = get_media_type(filename)

                cursor.execute("""
                    INSERT INTO media (name, path, size, media_type)
                    VALUES (?, ?, ?, ?)
                """, (filename, rel_path, size, media_type))
                count += 1
            except Exception as e:
                print(f"Error processing {filepath}: {e}")

    conn.commit()
    conn.close()
    print(f"Scanned {count} media files")

if __name__ == "__main__":
    scan_media()