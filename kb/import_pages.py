#!/usr/bin/env python3
"""Import WordPress pages into the knowledge base."""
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

def import_pages(db_path, pages_data):
    """Import pages into the knowledge base."""
    conn = sqlite3.connect(db_path)
    cursor = conn.cursor()

    # Create a 'pages' category for WordPress pages
    cursor.execute("SELECT id FROM categories WHERE name = '页面'",)
    row = cursor.fetchone()
    if row:
        page_cat_id = row[0]
    else:
        cursor.execute("INSERT INTO categories (name) VALUES ('页面')",)
        page_cat_id = cursor.lastrowid

    count = 0
    for page in pages_data:
        page_id = page['id']
        title = page['title']
        content = page['content']
        date = page['date']
        author = page.get('author', 'WordPress')

        # Skip empty pages
        if not content or len(content.strip()) < 10:
            print(f"Skipped: {title} (empty content)")
            continue

        markdown_content = convert_html_to_markdown(content)

        # Check if article already exists
        cursor.execute("SELECT id FROM articles WHERE id = ?", (page_id,))
        if cursor.fetchone():
            print(f"Already exists: {title}")
            continue

        cursor.execute(
            "INSERT INTO articles (id, title, content, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            (page_id, title, markdown_content, author, date, date)
        )

        # Link to '页面' category
        cursor.execute(
            "INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)",
            (page_id, page_cat_id)
        )

        count += 1
        print(f"Imported: {title} (author: {author}, content length: {len(markdown_content)})")

    conn.commit()
    conn.close()
    print(f"\nImport complete! Total: {count} pages imported")

if __name__ == '__main__':
    db_path = '/Users/pengtianyu/projects/management/kb/kb.db'

    # Sample pages data from WordPress
    pages = [
        {
            "id": 673,
            "title": "GO1",
            "content": "<h2>GO1环境</h2>\n<ul>\n<li>ros:melodic-ros-base-bionic docker镜像</li>\n<li>unitree_legged_sdk-3.8.0 GO1版SDK 下载后放置于GO_ws</li>\n<li>lcm1.4.0</li>\n</ul>\n<h2>代码获取</h2>\n<p>git clone <a href=\"http://team.techxartisan.com/txa/go_move.git\">http://team.techxartisan.com/txa/go_move.git</a></p>\n<p>配置environment</p>\n<pre><code>docker build -t &lt;image name&gt; .</code></pre>\n<h2>Dockerfile</h2>\n<pre><code class=\"language-dockerfile\">#GO1\nFROM ros:melodic-ros-base-bionic\n\nWORKDIR /\nRUN /bin/bash -c 'source ros_entrypoint.sh' &amp;&amp; mkdir lcm-1.4.0 &amp;&amp; mkdir GO_ws\n#传入依赖\nCOPY ./GO_ws /GO_ws\nCOPY ./lcm-1.4.0 /lcm-1.4.0\n\n#编译lcm\nWORKDIR /lcm-1.4.0\nRUN mkdir build\nWORKDIR /lcm-1.4.0/build\nRUN cmake .. &amp;&amp; make &amp;&amp; make install &amp;&amp; ln -s /usr/local/lib/liblcm.so.1 /usr/lib/x86_64-linux-gnu/liblcm.so.1\n\n#编译sdk以及依赖程序\nWORKDIR /GO_ws/src/unitree_legged_sdk-3.8.0\nRUN mkdir build &amp;&amp; cd build\n\nWORKDIR /GO_ws/src/unitree_legged_sdk-3.8.0/build\nRUN cmake .. &amp;&amp; make\n#更改Cmakelist\nWORKDIR /GO_ws/src\nRUN /bin/bash -c '. /opt/ros/melodic/setup.bash; catkin_init_workspace /GO_ws/src'\n#编译工作空间\nWORKDIR /GO_ws\nRUN /bin/bash -c '. /opt/ros/melodic/setup.bash; catkin_make'\nRUN echo \"source /GO_ws/devel/setup.bash\" &gt;&gt; ~/.bashrc\n#为python脚本添加执行权限\nWORKDIR /GO_ws/src/unitree_ros_to_real-3.8.0/unitree_legged_real/script\nRUN chmod a+x *.py</code></pre>",
            "date": "2023-03-29",
            "author": "ian"
        }
    ]

    import_pages(db_path, pages)
