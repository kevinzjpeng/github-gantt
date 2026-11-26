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

echo "=== Deployment complete ==="
echo "Service status:"
sudo systemctl status $SERVICE_NAME --no-pager

echo ""
echo "Knowledge Base is running at http://localhost:8080"
echo "Configure nginx to proxy kb.techxartisan.com to port 8080"