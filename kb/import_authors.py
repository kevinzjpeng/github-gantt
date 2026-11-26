#!/usr/bin/env python3
import csv
import sqlite3
import os

def import_from_tsv(db_path, tsv_path):
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    # Clear existing data
    cursor.execute("DELETE FROM articles")
    print("Cleared existing articles")

    with open(tsv_path, 'r', encoding='utf-8') as f:
        reader = csv.reader(f, delimiter='\t')
        for row in reader:
            if len(row) < 5:
                continue
            post_id, title, author_id, author_name, date = row[0], row[1], row[2], row[3], row[4]
            date = date[:10]  # Just date part

            cursor.execute(
                "INSERT INTO articles (id, title, content, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
                (post_id, title, "", author_name, date, date)
            )
            print(f"Imported: {title} (作者: {author_name}, 日期: {date})")

    conn.commit()
    conn.close()
    print("Import complete!")

if __name__ == '__main__':
    db_path = '/Users/pengtianyu/projects/management/kb/kb.db'
    tsv_path = '/tmp/wp_posts_with_authors.tsv'
    import_from_tsv(db_path, tsv_path)