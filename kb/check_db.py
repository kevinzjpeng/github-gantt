import sqlite3
conn = sqlite3.connect("kb.db")
cursor = conn.cursor()

# Check for non-webp images
cursor.execute("SELECT name FROM media WHERE media_type = 'image' AND name NOT LIKE '%.webp'")
rows = cursor.fetchall()
print(f"Non-webp images: {len(rows)}")
for row in rows[:10]:
    print(row)

# Check for duplicates
print("\n--- Duplicates ---")
cursor.execute("""
    SELECT name, COUNT(*) as cnt
    FROM media
    WHERE media_type = 'image'
    GROUP BY name
    HAVING cnt > 1
    ORDER BY cnt DESC
    LIMIT 10
""")
for row in cursor.fetchall():
    print(row)

conn.close()
