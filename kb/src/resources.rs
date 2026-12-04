use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceStatus {
    Active,
    Inactive,
    Maintenance,
    Decommissioned,
}

impl ResourceStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Inactive => "inactive",
            Self::Maintenance => "maintenance",
            Self::Decommissioned => "decommissioned",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "active" => Ok(Self::Active),
            "inactive" => Ok(Self::Inactive),
            "maintenance" => Ok(Self::Maintenance),
            "decommissioned" => Ok(Self::Decommissioned),
            _ => Err(format!("Unknown resource status: {}", value)),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Active => "运行中",
            Self::Inactive => "已停用",
            Self::Maintenance => "维护中",
            Self::Decommissioned => "已退役",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceType {
    Server,
    Container,
    Service,
    Network,
    Storage,
}

impl ResourceType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Container => "container",
            Self::Service => "service",
            Self::Network => "network",
            Self::Storage => "storage",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "server" => Ok(Self::Server),
            "container" => Ok(Self::Container),
            "service" => Ok(Self::Service),
            "network" => Ok(Self::Network),
            "storage" => Ok(Self::Storage),
            _ => Err(format!("Unknown resource type: {}", value)),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Server => "服务器",
            Self::Container => "容器",
            Self::Service => "服务",
            Self::Network => "网络设备",
            Self::Storage => "存储",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Resource {
    pub id: i64,
    pub name: String,
    pub resource_type: String,
    pub os: String,
    pub os_version: String,
    pub kernel: String,
    pub arch: String,
    pub public_ip: String,
    pub private_ip: String,
    pub ssh_port: i64,
    pub cpu: String,
    pub memory_gb: Option<f64>,
    pub disk_gb: Option<f64>,
    pub status: String,
    pub provider: String,
    pub region: String,
    pub role: String,
    pub notes: String,
    pub created_by_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
pub struct ResourceFilters {
    pub status: Option<String>,
    pub resource_type: Option<String>,
    pub provider: Option<String>,
}

pub fn list_resources(
    conn: &Connection,
    filters: &ResourceFilters,
) -> Result<Vec<Resource>, String> {
    let mut sql = String::from(
        "SELECT id, name, resource_type, os, os_version, kernel, arch, \
         public_ip, private_ip, ssh_port, cpu, memory_gb, disk_gb, \
         status, provider, region, role, notes, created_by_id, \
         created_at, updated_at FROM resources WHERE 1=1",
    );
    let mut param_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(status) = &filters.status {
        if !status.is_empty() {
            param_values.push(Box::new(status.clone()));
            sql.push_str(&format!(" AND status = ?{}", param_values.len()));
        }
    }
    if let Some(resource_type) = &filters.resource_type {
        if !resource_type.is_empty() {
            param_values.push(Box::new(resource_type.clone()));
            sql.push_str(&format!(
                " AND resource_type = ?{}",
                param_values.len()
            ));
        }
    }
    if let Some(provider) = &filters.provider {
        if !provider.is_empty() {
            param_values.push(Box::new(provider.clone()));
            sql.push_str(&format!(" AND provider = ?{}", param_values.len()));
        }
    }

    sql.push_str(" ORDER BY updated_at DESC");

    let params_refs: Vec<&dyn rusqlite::types::ToSql> =
        param_values.iter().map(|p| p.as_ref()).collect();

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params_refs.as_slice(), |row| {
            Ok(Resource {
                id: row.get(0)?,
                name: row.get(1)?,
                resource_type: row.get(2)?,
                os: row.get(3)?,
                os_version: row.get(4)?,
                kernel: row.get(5)?,
                arch: row.get(6)?,
                public_ip: row.get(7)?,
                private_ip: row.get(8)?,
                ssh_port: row.get(9)?,
                cpu: row.get(10)?,
                memory_gb: row.get(11)?,
                disk_gb: row.get(12)?,
                status: row.get(13)?,
                provider: row.get(14)?,
                region: row.get(15)?,
                role: row.get(16)?,
                notes: row.get(17)?,
                created_by_id: row.get(18)?,
                created_at: row.get(19)?,
                updated_at: row.get(20)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut resources = Vec::new();
    for row in rows {
        resources.push(row.map_err(|e| e.to_string())?);
    }
    Ok(resources)
}

pub fn get_resource(conn: &Connection, id: i64) -> Result<Option<Resource>, String> {
    conn.query_row(
        "SELECT id, name, resource_type, os, os_version, kernel, arch, \
         public_ip, private_ip, ssh_port, cpu, memory_gb, disk_gb, \
         status, provider, region, role, notes, created_by_id, \
         created_at, updated_at FROM resources WHERE id = ?1",
        [id],
        |row| {
            Ok(Resource {
                id: row.get(0)?,
                name: row.get(1)?,
                resource_type: row.get(2)?,
                os: row.get(3)?,
                os_version: row.get(4)?,
                kernel: row.get(5)?,
                arch: row.get(6)?,
                public_ip: row.get(7)?,
                private_ip: row.get(8)?,
                ssh_port: row.get(9)?,
                cpu: row.get(10)?,
                memory_gb: row.get(11)?,
                disk_gb: row.get(12)?,
                status: row.get(13)?,
                provider: row.get(14)?,
                region: row.get(15)?,
                role: row.get(16)?,
                notes: row.get(17)?,
                created_by_id: row.get(18)?,
                created_at: row.get(19)?,
                updated_at: row.get(20)?,
            })
        },
    )
    .optional()
    .map_err(|e| e.to_string())
}

pub fn create_resource(
    conn: &Connection,
    name: &str,
    resource_type: &str,
    os: &str,
    os_version: &str,
    kernel: &str,
    arch: &str,
    public_ip: &str,
    private_ip: &str,
    ssh_port: i64,
    cpu: &str,
    memory_gb: Option<f64>,
    disk_gb: Option<f64>,
    status: &str,
    provider: &str,
    region: &str,
    role: &str,
    notes: &str,
    created_by_id: Option<i64>,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO resources (name, resource_type, os, os_version, kernel, arch, \
         public_ip, private_ip, ssh_port, cpu, memory_gb, disk_gb, \
         status, provider, region, role, notes, created_by_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![
            name,
            resource_type,
            os,
            os_version,
            kernel,
            arch,
            public_ip,
            private_ip,
            ssh_port,
            cpu,
            memory_gb,
            disk_gb,
            status,
            provider,
            region,
            role,
            notes,
            created_by_id,
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

pub fn update_resource(
    conn: &Connection,
    id: i64,
    name: &str,
    resource_type: &str,
    os: &str,
    os_version: &str,
    kernel: &str,
    arch: &str,
    public_ip: &str,
    private_ip: &str,
    ssh_port: i64,
    cpu: &str,
    memory_gb: Option<f64>,
    disk_gb: Option<f64>,
    status: &str,
    provider: &str,
    region: &str,
    role: &str,
    notes: &str,
) -> Result<bool, String> {
    let changed = conn
        .execute(
            "UPDATE resources SET name=?1, resource_type=?2, os=?3, os_version=?4, \
             kernel=?5, arch=?6, public_ip=?7, private_ip=?8, ssh_port=?9, \
             cpu=?10, memory_gb=?11, disk_gb=?12, status=?13, provider=?14, \
             region=?15, role=?16, notes=?17, \
             updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') \
             WHERE id=?18",
            params![
                name,
                resource_type,
                os,
                os_version,
                kernel,
                arch,
                public_ip,
                private_ip,
                ssh_port,
                cpu,
                memory_gb,
                disk_gb,
                status,
                provider,
                region,
                role,
                notes,
                id,
            ],
        )
        .map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

pub fn delete_resource(conn: &Connection, id: i64) -> Result<bool, String> {
    let changed = conn
        .execute("DELETE FROM resources WHERE id = ?1", [id])
        .map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

pub fn list_providers(conn: &Connection) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("SELECT DISTINCT provider FROM resources WHERE provider <> '' ORDER BY provider")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut providers = Vec::new();
    for row in rows {
        providers.push(row.map_err(|e| e.to_string())?);
    }
    Ok(providers)
}
