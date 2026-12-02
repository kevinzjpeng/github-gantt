import sqlite3
import os
import re

conn = sqlite3.connect("kb.db")
cursor = conn.cursor()

# Get all articles
cursor.execute("SELECT id, title, content FROM articles")
articles = cursor.fetchall()

print(f"Total articles: {len(articles)}")
print("\n--- Checking image references ---")

issues = []

for article_id, title, content in articles:
    # Find all image URLs in content
    # Pattern: /media/... or https://.../media/...
    matches = re.findall(r'(/media/[^\s\)]+)', content)

    if matches:
        for img_path in matches:
            # Remove leading slash and convert to file path
            rel_path = img_path.lstrip('/')
            full_path = os.path.join("static", rel_path)

            # Check if file exists
            if not os.path.exists(full_path):
                issues.append({
                    'article_id': article_id,
                    'title': title,
                    'image': img_path,
                    'issue': 'File not found'
                })

print(f"\nFound {len(issues)} missing image references:")
for issue in issues[:20]:  # Show first 20
    print(f"Article {issue['article_id']}: {issue['title']}")
    print(f"  Missing: {issue['image']}")
    print()

if len(issues) > 20:
    print(f"... and {len(issues) - 20} more")

conn.close()
