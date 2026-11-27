#!/bin/bash
# Knowledge Base Deployment SCRIPT

set -e

PROJECT_DIR="/home/bbot/projects/kb"
SERVICE_NAME="kb"

echo "=== Building Knowledge Base ==="
cd "$PROJECT_DIR"

# Source cargo environment
source "$HOME/.cargo/env"

# Build release version
echo "Building release binary..."
cargo build --release

echo "=== Setting up systemd service ==="

# Create systemd service file
cat > /tmp/$SERVICE_NAME.service << 'EOF'
[Unit]
Description=Knowledge Base Website
After=network.target

[Service]
Type=simple
User=bbot
WorkingDirectory=/home/bbot/projects/kb
Environment=PATH=/home/bbot/.cargo/bin:/usr/local/bin:/usr/bin:/bin
Environment=FEISHU_APP_ID=your_app_id
Environment=FEISHU_APP_SECRET=your_app_secret
Environment=FEISHU_REDIRECT_URI=https://kb.techxartisan.com/auth/feishu/callback
ExecStart=/home/bbot/projects/kb/target/release/kb
Restart=on-failure
RestartSec=5
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
EOF

# Install service
sudo cp /tmp/$SERVICE_NAME.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable $SERVICE_NAME
sudo systemctl restart $SERVICE_NAME

echo "=== Setting up backup service ==="

# Create systemd user service for backup
mkdir -p ~/.config/systemd/user/
cat > ~/.config/systemd/user/kb-backup.service << 'EOF'
[Unit]
Description=Knowledge Base Daily Backup
After=network.target

[Service]
Type=oneshot
ExecStart=/home/bbot/projects/kb/backup.sh
WorkingDirectory=/home/bbot/projects/kb

[Install]
WantedBy=default.target
EOF

# Create systemd user timer for daily backup at 3:00 AM
cat > ~/.config/systemd/user/kb-backup.timer << 'EOF'
[Unit]
Description=Run Knowledge Base Backup Daily at 3:00 AM

[Timer]
OnCalendar=*-*-* 03:00:00
Persistent=true

[Install]
WantedBy=timers.target
EOF

# Enable and start the backup timer
systemctl --user daemon-reload
systemctl --user enable kb-backup.timer
systemctl --user start kb-backup.timer

echo "=== Deployment complete ==="
echo "Service status:"
sudo systemctl status $SERVICE_NAME --no-pager

echo ""
echo "Backup timer status:"
systemctl --user status kb-backup.timer --no-pager

echo ""
echo "Knowledge Base is running at http://localhost:8080"
echo "Configure nginx to proxy kb.techxartisan.com to port 8080"
echo "Daily backups will run at 3:00 AM, keeping 7 days of backups"