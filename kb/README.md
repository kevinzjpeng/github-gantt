# 企业知识库 (Knowledge Base)

基于 Rust + Axum + SQLite 构建的企业内部知识库系统。

## 功能特性

- ✅ 文章 CRUD (创建、读取、更新、删除)
- ✅ Markdown 支持
- ✅ 全文搜索 (标题和内容)
- ✅ 简洁的 Web 界面
- ✅ SQLite 数据库 (无需额外配置)

## 快速开始

### 构建

```bash
cargo build --release
```

### 运行

```bash
./target/release/kb
```

服务将在 `http://localhost:3000` 启动。

### 使用

1. 访问 `http://localhost:3000` 查看文章列表
2. 点击"新建文章"创建新文章
3. 使用 Markdown 语法编写内容
4. 通过搜索框搜索文章标题和内容

## 技术栈

- **后端框架**: Axum 0.7
- **数据库**: SQLite (通过 rusqlite)
- **模板引擎**: Askama
- **Markdown 渲染**: pulldown-cmark
- **样式**: Tailwind CSS (CDN)

## 数据存储

所有数据存储在 `kb.db` SQLite 数据库文件中，首次运行时自动创建。

## 开发

```bash
cargo run
```

修改代码后会自动重新编译。
