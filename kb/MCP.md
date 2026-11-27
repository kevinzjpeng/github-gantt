# 知识库 MCP 服务器

知识库系统现已支持 MCP (Model Context Protocol) 功能，允许 AI agent 通过标准协议直接操作文章。

## 功能

MCP 服务器提供以下工具：

### 文章管理
- **list_articles** - 列出所有文章（支持分页）
- **get_article** - 获取单篇文章详情
- **create_article** - 创建新文章
- **update_article** - 更新现有文章
- **delete_article** - 删除文章

### 搜索与分类
- **search_articles** - 按标题或内容搜索文章
- **list_categories** - 列出所有分类及文章数量

## 配置

### 获取 MCP Token

1. 登录知识库后，点击右上角的 "🤖 MCP" 按钮
2. 或直接访问 `/profile/mcp`
3. 点击 "✨ 生成 MCP Token" 生成你的专属 Token
4. 复制 Token 用于配置客户端

### Claude Code 配置

在项目根目录的 `.mcp.json` 文件中配置 MCP 服务器：

```json
{
  "mcpServers": {
    "kb": {
      "type": "http",
      "url": "https://kb.techxartisan.com/api/mcp",
      "headers": {
        "Authorization": "Bearer YOUR_TOKEN_HERE"
      }
    }
  }
}
```

将 `YOUR_TOKEN_HERE` 替换为你在 `/profile/mcp` 页面生成的 Token。

### 使用示例

在 Claude Code 中，你可以直接使用 MCP 工具：

```
请帮我创建一篇关于 ESP32 开发的文章，标题为"ESP32 WiFi 配置指南"，作者为"张三"，分类为"嵌入式开发"
```

```
搜索所有包含"树莓派"的文章
```

```
更新文章 ID 1234，添加新的章节内容
```

## 权限控制

- 用户只能编辑/删除自己创建的文章
- 管理员拥有所有权限
- Token 绑定用户身份，创建的文章作者自动设为你的显示名称

## 技术细节

- **协议版本**: 2024-11-05
- **传输方式**: HTTP JSON-RPC 2.0
- **认证方式**: Bearer Token
- **数据库**: SQLite (kb.db)
- **服务器二进制**: `target/release/kb-mcp` (stdio 版本) 和主服务内置的 HTTP 端点

## 环境变量

- `KB_DB_PATH` - 数据库文件路径（默认：`kb.db`）

## 构建

```bash
cargo build --release --bin kb-mcp
```

## 测试

```bash
# 测试 HTTP API 端点
curl -X POST https://kb.techxartisan.com/api/mcp \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer YOUR_TOKEN" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}'
```
