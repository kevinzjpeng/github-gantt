#!/bin/bash
# Daily backup script for knowledge base
# Backs up database, media files, and article content
# Keeps 7 days of backups

set -e

# Auto-detect paths based on environment
if [ -d "/home/bbot/projects/kb" ]; then
    # Server environment
    KB_DIR="/home/bbot/projects/kb"
    BACKUP_DIR="/home/bbot/projects/kb/backups"
else
    # Local development environment
    KB_DIR="$(cd "$(dirname "$0")" && pwd)"
    BACKUP_DIR="$KB_DIR/backups"
fi

DATE=$(date +%Y%m%d_%H%M%S)
RETENTION_DAYS=7

# Create backup directory
mkdir -p "$BACKUP_DIR"

echo "=== Starting backup at $(date) ==="
echo "Backup directory: $BACKUP_DIR"

# 1. Backup database
if [ -f "$KB_DIR/kb.db" ]; then
    echo "Backing up database..."
    sqlite3 "$KB_DIR/kb.db" ".backup $BACKUP_DIR/kb_db_$DATE.db"
    gzip "$BACKUP_DIR/kb_db_$DATE.db"
else
    echo "Database file not found, skipping..."
fi

# 2. Backup media files (if exists)
if [ -d "$KB_DIR/static/media" ]; then
    echo "Backing up media files..."
    tar -czf "$BACKUP_DIR/media_$DATE.tar.gz" -C "$KB_DIR" static/media
else
    echo "Media directory not found, skipping..."
fi

# 3. Backup article content (data/pages and data/posts)
if [ -d "$KB_DIR/data" ]; then
    echo "Backing up article content..."
    tar -czf "$BACKUP_DIR/data_$DATE.tar.gz" -C "$KB_DIR" data
else
    echo "Data directory not found, skipping..."
fi

# 4. Clean old backups (older than RETENTION_DAYS)
echo "Cleaning backups older than $RETENTION_DAYS days..."
find "$BACKUP_DIR" -name "kb_db_*.db.gz" -mtime +$RETENTION_DAYS -delete
find "$BACKUP_DIR" -name "media_*.tar.gz" -mtime +$RETENTION_DAYS -delete
find "$BACKUP_DIR" -name "data_*.tar.gz" -mtime +$RETENTION_DAYS -delete

# Show backup summary
echo "=== Backup completed at $(date) ==="
echo "Backup files in $BACKUP_DIR:"
ls -lh "$BACKUP_DIR"
echo "Total backup size: $(du -sh "$BACKUP_DIR" | cut -f1)"