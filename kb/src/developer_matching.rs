use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct ProfileInput {
    pub skills: Vec<String>,
    pub weekly_capacity_hours: i64,
    pub wip_limit: i64,
    pub notes: String,
}

#[derive(Debug, Clone)]
pub struct ProfileView {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub github_login: Option<String>,
    pub skills: Vec<String>,
    pub skills_text: String,
    pub weekly_capacity_hours: i64,
    pub wip_limit: i64,
    pub notes: String,
    pub open_tasks: i64,
    pub weighted_load: i64,
    pub overdue_tasks: i64,
    pub completed_tasks: i64,
    pub assignment_suggestions: i64,
    pub accepted_assignments: i64,
    pub completed_assignments: i64,
}

impl ProfileView {
    pub fn github_login_text(&self) -> String {
        self.github_login.clone().unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct SuggestionView {
    pub analysis_id: i64,
    pub task_id: i64,
    pub issue_title: String,
    pub user_id: i64,
    pub display_name: String,
    pub rank: i64,
    pub score: f64,
    pub score_label: String,
    pub skill_fit: f64,
    pub skill_label: String,
    pub availability: f64,
    pub availability_label: String,
    pub history_score: f64,
    pub history_label: String,
    pub matched_skills: Vec<String>,
    pub evidence: Vec<String>,
    pub decision: Option<String>,
    pub can_decide: bool,
}

pub fn parse_skills(raw: &str) -> Result<Vec<String>, String> {
    let mut skills = Vec::new();
    let mut seen = HashSet::new();
    for value in raw.split([',', '，', '\n']) {
        let skill = value.trim().chars().take(32).collect::<String>();
        if skill.is_empty() {
            continue;
        }
        if seen.insert(skill.to_lowercase()) {
            skills.push(skill);
        }
    }
    if skills.len() > 20 {
        return Err("技能标签不能超过 20 个".to_string());
    }
    Ok(skills)
}

pub fn save_profile(conn: &Connection, user_id: i64, input: &ProfileInput) -> Result<(), String> {
    if !(0..=80).contains(&input.weekly_capacity_hours) {
        return Err("每周容量必须为 0 到 80 小时".to_string());
    }
    if !(0..=20).contains(&input.wip_limit) {
        return Err("WIP 上限必须为 0 到 20".to_string());
    }
    let notes = input.notes.trim().chars().take(500).collect::<String>();
    let skills = input
        .skills
        .iter()
        .map(|skill| skill.trim().chars().take(32).collect::<String>())
        .filter(|skill| !skill.is_empty())
        .collect::<Vec<_>>();
    if skills.len() > 20 {
        return Err("技能标签不能超过 20 个".to_string());
    }
    conn.execute(
        "INSERT INTO developer_profiles (user_id,skills_json,weekly_capacity_hours,wip_limit,notes,updated_at)
         VALUES (?1,?2,?3,?4,?5,CURRENT_TIMESTAMP)
         ON CONFLICT(user_id) DO UPDATE SET skills_json=excluded.skills_json,
         weekly_capacity_hours=excluded.weekly_capacity_hours,wip_limit=excluded.wip_limit,
         notes=excluded.notes,updated_at=CURRENT_TIMESTAMP",
        params![
            user_id,
            serde_json::to_string(&skills).map_err(|_| "技能标签保存失败".to_string())?,
            input.weekly_capacity_hours,
            input.wip_limit,
            notes
        ],
    )
    .map_err(|_| "开发者画像保存失败".to_string())?;
    Ok(())
}

fn has_github_binding(profile: &ProfileView) -> bool {
    profile
        .github_login
        .as_deref()
        .is_some_and(|login| !login.trim().is_empty())
}

pub fn list_profiles(conn: &Connection) -> Result<Vec<ProfileView>, String> {
    let mut statement = conn
        .prepare(
            "SELECT u.id,u.username,u.display_name,
                    COALESCE(p.skills_json,'[]'),COALESCE(p.weekly_capacity_hours,20),
                    COALESCE(p.wip_limit,3),COALESCE(p.notes,''),
                    COALESCE(SUM(CASE WHEN t.status NOT IN ('done','cancelled') THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN t.status NOT IN ('done','cancelled') THEN
                        CASE t.priority WHEN 'urgent' THEN 5 WHEN 'high' THEN 3 WHEN 'medium' THEN 2 ELSE 1 END ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN t.due_date IS NOT NULL AND t.due_date < date('now') AND t.status NOT IN ('done','cancelled') THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN t.status='done' THEN 1 ELSE 0 END),0),
                    (SELECT COUNT(*) FROM ai_feedback_events f WHERE f.source_type='assignment' AND f.suggested_assignee_id=u.id),
                    (SELECT COUNT(*) FROM ai_feedback_events f WHERE f.source_type='assignment' AND f.suggested_assignee_id=u.id AND f.decision='accepted'),
                    (SELECT COUNT(*) FROM ai_feedback_events f WHERE f.source_type='assignment' AND f.suggested_assignee_id=u.id AND f.decision='accepted' AND f.outcome='done'),
                    u.github_login
             FROM users u
             LEFT JOIN developer_profiles p ON p.user_id=u.id
             LEFT JOIN tasks t ON t.assignee_id=u.id
             GROUP BY u.id,u.username,u.display_name,u.github_login,p.skills_json,p.weekly_capacity_hours,p.wip_limit,p.notes
             ORDER BY u.display_name,u.id",
        )
        .map_err(|_| "读取开发者画像失败".to_string())?;
    let rows = statement
        .query_map([], |row| {
            let skills_json: String = row.get(3)?;
            let skills = serde_json::from_str::<Vec<String>>(&skills_json).unwrap_or_default();
            Ok(ProfileView {
                user_id: row.get(0)?,
                username: row.get(1)?,
                display_name: row.get(2)?,
                skills_text: skills.join(", "),
                skills,
                weekly_capacity_hours: row.get(4)?,
                wip_limit: row.get(5)?,
                notes: row.get(6)?,
                open_tasks: row.get(7)?,
                weighted_load: row.get(8)?,
                overdue_tasks: row.get(9)?,
                completed_tasks: row.get(10)?,
                assignment_suggestions: row.get(11)?,
                accepted_assignments: row.get(12)?,
                completed_assignments: row.get(13)?,
                github_login: row.get(14)?,
            })
        })
        .map_err(|_| "读取开发者画像失败".to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| "读取开发者画像失败".to_string())
}

pub fn skill_fit(skills: &[String], issue_text: &str) -> (f64, Vec<String>) {
    if skills.is_empty() {
        return (0.5, Vec::new());
    }
    let text = issue_text.to_lowercase();
    let matched = skills
        .iter()
        .filter(|skill| text.contains(&skill.to_lowercase()))
        .cloned()
        .collect::<Vec<_>>();
    if matched.is_empty() {
        return (0.1, matched);
    }
    ((0.55_f64 + 0.15 * matched.len() as f64).min(1.0), matched)
}

pub fn availability(
    open_tasks: i64,
    weighted_load: i64,
    weekly_capacity_hours: i64,
    wip_limit: i64,
    hours_per_task: i64,
) -> f64 {
    let wip = if wip_limit > 0 {
        1.0 - (open_tasks as f64 / wip_limit as f64).min(1.0)
    } else {
        1.0
    };
    let capacity = if weekly_capacity_hours > 0 {
        1.0 - ((weighted_load.max(0) as f64 * hours_per_task.max(1) as f64)
            / weekly_capacity_hours as f64)
            .min(1.0)
    } else {
        1.0
    };
    wip.min(capacity).clamp(0.0, 1.0)
}

pub fn history_score(completed_same_repo: i64) -> f64 {
    let completed = completed_same_repo.max(0) as f64;
    (completed + 1.0) / (completed + 3.0)
}

pub fn matching_score(skill_fit: f64, availability: f64, history_score: f64) -> f64 {
    (skill_fit.clamp(0.0, 1.0)
        * availability.clamp(0.0, 1.0)
        * history_score.clamp(0.0, 1.0)
        * 100.0)
        .clamp(0.0, 100.0)
}

pub fn generate_for_report(
    conn: &Connection,
    report_id: i64,
    hours_per_task: i64,
    limit: usize,
) -> Result<usize, String> {
    conn.execute(
        "DELETE FROM assignment_suggestions WHERE analysis_id IN
         (SELECT id FROM ai_issue_analyses WHERE report_id=?1)",
        [report_id],
    )
    .map_err(|_| "清理旧派单建议失败".to_string())?;

    let profiles = list_profiles(conn)?
        .into_iter()
        .map(|profile| (profile.user_id, profile))
        .collect::<HashMap<_, _>>();
    let mut members: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut responsible_members: HashMap<i64, HashSet<i64>> = HashMap::new();
    let mut member_statement = conn
        .prepare("SELECT project_id,user_id,responsible FROM project_members ORDER BY user_id")
        .map_err(|_| "读取项目成员失败".to_string())?;
    let member_rows = member_statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)? != 0,
            ))
        })
        .map_err(|_| "读取项目成员失败".to_string())?;
    for row in member_rows {
        let (project_id, user_id, responsible) = row.map_err(|_| "读取项目成员失败".to_string())?;
        members.entry(project_id).or_default().push(user_id);
        if responsible {
            responsible_members
                .entry(project_id)
                .or_default()
                .insert(user_id);
        }
    }

    let mut history: HashMap<(i64, i64), i64> = HashMap::new();
    let mut history_statement = conn
        .prepare(
            "SELECT assignee_id,github_repo_id,COUNT(*) FROM tasks
             WHERE status='done' AND assignee_id IS NOT NULL AND github_repo_id IS NOT NULL
               AND date(COALESCE(completed_at,updated_at)) >= date('now','-180 days')
             GROUP BY assignee_id,github_repo_id",
        )
        .map_err(|_| "读取历史模块表现失败".to_string())?;
    let history_rows = history_statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|_| "读取历史模块表现失败".to_string())?;
    for row in history_rows {
        let (user_id, repo_id, count) = row.map_err(|_| "读取历史模块表现失败".to_string())?;
        history.insert((user_id, repo_id), count);
    }

    let mut issue_statement = conn
        .prepare(
            "SELECT a.id,t.id,t.project_id,t.title,t.description,COALESCE(t.github_repo_id,0),
                    t.assignee_id,COALESCE(r.full_name,''),t.github_issue_url IS NOT NULL
             FROM ai_issue_analyses a
             JOIN tasks t ON t.id=a.task_id
             LEFT JOIN github_repos r ON r.id=t.github_repo_id
             WHERE a.report_id=?1
             ORDER BY a.score DESC,a.id",
        )
        .map_err(|_| "读取派单 Issue 失败".to_string())?;
    let issue_rows = issue_statement
        .query_map([report_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, i64>(8)? != 0,
            ))
        })
        .map_err(|_| "读取派单 Issue 失败".to_string())?;

    let mut created = 0;
    for row in issue_rows {
        let (
            analysis_id,
            task_id,
            project_id,
            title,
            description,
            repo_id,
            assignee_id,
            repo_name,
            is_github_issue,
        ) = row.map_err(|_| "读取派单 Issue 失败".to_string())?;
        let issue_text = format!("{} {} {}", title, description, repo_name);
        let team = responsible_members.get(&project_id);
        let mut candidates = Vec::new();
        for user_id in members.get(&project_id).into_iter().flatten() {
            if Some(*user_id) == assignee_id {
                continue;
            }
            let Some(profile) = profiles.get(user_id) else {
                continue;
            };
            if is_github_issue && !has_github_binding(profile) {
                continue;
            }
            if is_github_issue && team.is_some_and(|team| !team.contains(user_id)) {
                continue;
            }
            let (skill, matched_skills) = skill_fit(&profile.skills, &issue_text);
            let available = availability(
                profile.open_tasks,
                profile.weighted_load,
                profile.weekly_capacity_hours,
                profile.wip_limit,
                hours_per_task,
            );
            let completed_same_repo = history.get(&(*user_id, repo_id)).copied().unwrap_or(0);
            let historical = history_score(completed_same_repo);
            let score = matching_score(skill, available, historical);
            let evidence = vec![
                if matched_skills.is_empty() {
                    if profile.skills.is_empty() {
                        "未声明技能标签，技能分使用中性值 0.50".to_string()
                    } else {
                        "Issue 文本未命中已声明技能，技能分 0.10".to_string()
                    }
                } else {
                    format!("命中技能：{}", matched_skills.join("、"))
                },
                format!(
                    "全局未完成 {} 项，加权负载 {}；WIP {}/{}，每周容量 {} 小时",
                    profile.open_tasks,
                    profile.weighted_load,
                    profile.open_tasks,
                    if profile.wip_limit == 0 {
                        "不限".to_string()
                    } else {
                        profile.wip_limit.to_string()
                    },
                    if profile.weekly_capacity_hours == 0 {
                        "不限".to_string()
                    } else {
                        profile.weekly_capacity_hours.to_string()
                    }
                ),
                format!("近 180 天同仓库完成 {} 项", completed_same_repo),
            ];
            candidates.push((
                profile.display_name.clone(),
                *user_id,
                score,
                skill,
                available,
                historical,
                matched_skills,
                evidence,
            ));
        }
        candidates.sort_by(|left, right| {
            right
                .2
                .partial_cmp(&left.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
                .then_with(|| left.1.cmp(&right.1))
        });
        for (index, candidate) in candidates.into_iter().take(limit.min(3)).enumerate() {
            let (
                _display_name,
                user_id,
                score,
                skill,
                available,
                historical,
                matched_skills,
                evidence,
            ) = candidate;
            conn.execute(
                "INSERT INTO assignment_suggestions
                 (analysis_id,task_id,user_id,rank,score,skill_fit,availability,history_score,matched_skills_json,evidence_json)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    analysis_id,
                    task_id,
                    user_id,
                    index as i64 + 1,
                    score,
                    skill,
                    available,
                    historical,
                    serde_json::to_string(&matched_skills).unwrap(),
                    serde_json::to_string(&evidence).unwrap()
                ],
            )
            .map_err(|_| "保存派单建议失败".to_string())?;
            created += 1;
        }
    }
    Ok(created)
}

pub fn suggestions_for_report(
    conn: &Connection,
    report_id: i64,
) -> Result<Vec<SuggestionView>, String> {
    let mut statement = conn
        .prepare(
            "SELECT s.analysis_id,s.task_id,t.title,s.user_id,u.display_name,s.rank,s.score,
                    s.skill_fit,s.availability,s.history_score,s.matched_skills_json,s.evidence_json
             FROM assignment_suggestions s
             JOIN ai_issue_analyses a ON a.id=s.analysis_id
             JOIN tasks t ON t.id=s.task_id
             JOIN users u ON u.id=s.user_id
             WHERE a.report_id=?1
               AND (
                    t.github_issue_url IS NULL
                    OR (
                        COALESCE(TRIM(u.github_login), '') <> ''
                        AND (
                            NOT EXISTS (
                                SELECT 1 FROM project_members pm_team
                                WHERE pm_team.project_id = t.project_id
                                  AND pm_team.responsible = 1
                            )
                            OR EXISTS (
                                SELECT 1 FROM project_members pm_resp
                                WHERE pm_resp.project_id = t.project_id
                                  AND pm_resp.user_id = s.user_id
                                  AND pm_resp.responsible = 1
                            )
                        )
                    )
               )
             ORDER BY a.score DESC,s.rank,s.id",
        )
        .map_err(|_| "读取派单建议失败".to_string())?;
    let rows = statement
        .query_map([report_id], |row| {
            let matched_skills_json: String = row.get(10)?;
            let evidence_json: String = row.get(11)?;
            let score: f64 = row.get(6)?;
            let skill_fit: f64 = row.get(7)?;
            let availability: f64 = row.get(8)?;
            let history_score: f64 = row.get(9)?;
            Ok(SuggestionView {
                analysis_id: row.get(0)?,
                task_id: row.get(1)?,
                issue_title: row.get(2)?,
                user_id: row.get(3)?,
                display_name: row.get(4)?,
                rank: row.get(5)?,
                score,
                score_label: format!("{:.1}", score),
                skill_fit,
                skill_label: format!("{:.2}", skill_fit),
                availability,
                availability_label: format!("{:.2}", availability),
                history_score,
                history_label: format!("{:.2}", history_score),
                matched_skills: serde_json::from_str(&matched_skills_json).unwrap_or_default(),
                evidence: serde_json::from_str(&evidence_json).unwrap_or_default(),
                decision: None,
                can_decide: false,
            })
        })
        .map_err(|_| "读取派单建议失败".to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| "读取派单建议失败".to_string())
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskCandidate {
    pub user_id: i64,
    pub display_name: String,
    pub score: f64,
    pub score_label: String,
    pub skill_fit: f64,
    pub availability: f64,
    pub history_score: f64,
    pub matched_skills: Vec<String>,
    pub evidence: Vec<String>,
}

pub fn suggest_for_task(
    conn: &Connection,
    task_id: i64,
    hours_per_task: i64,
    limit: usize,
) -> Result<Vec<TaskCandidate>, String> {
    let (project_id, title, description, repo_id, assignee_id, repo_name, is_github_issue) = conn
        .query_row(
            "SELECT t.project_id,t.title,t.description,COALESCE(t.github_repo_id,0),
                    t.assignee_id,COALESCE(r.full_name,''),t.github_issue_url IS NOT NULL
             FROM tasks t LEFT JOIN github_repos r ON r.id=t.github_repo_id
             WHERE t.id=?1",
            [task_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)? != 0,
                ))
            },
        )
        .map_err(|_| "读取任务失败".to_string())?;

    let profiles = list_profiles(conn)?
        .into_iter()
        .map(|profile| (profile.user_id, profile))
        .collect::<HashMap<_, _>>();

    let mut members: Vec<i64> = Vec::new();
    let mut responsible_members: HashSet<i64> = HashSet::new();
    let member_rows = conn
        .prepare(
            "SELECT user_id,responsible FROM project_members WHERE project_id=?1 ORDER BY user_id",
        )
        .map_err(|_| "读取项目成员失败".to_string())?
        .query_map([project_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)? != 0))
        })
        .map_err(|_| "读取项目成员失败".to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "读取项目成员失败".to_string())?;
    for (user_id, responsible) in member_rows {
        members.push(user_id);
        if responsible {
            responsible_members.insert(user_id);
        }
    }

    let mut history: HashMap<i64, i64> = HashMap::new();
    if repo_id > 0 {
        let mut stmt = conn
            .prepare(
                "SELECT assignee_id,COUNT(*) FROM tasks
                 WHERE status='done' AND assignee_id IS NOT NULL AND github_repo_id=?1
                   AND date(COALESCE(completed_at,updated_at)) >= date('now','-180 days')
                 GROUP BY assignee_id",
            )
            .map_err(|_| "读取历史表现失败".to_string())?;
        let rows = stmt
            .query_map([repo_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|_| "读取历史表现失败".to_string())?;
        for row in rows {
            let (user_id, count) = row.map_err(|_| "读取历史表现失败".to_string())?;
            history.insert(user_id, count);
        }
    }

    let issue_text = format!("{} {} {}", title, description, repo_name);
    let mut candidates = Vec::new();

    for user_id in members {
        if Some(user_id) == assignee_id {
            continue;
        }
        let Some(profile) = profiles.get(&user_id) else {
            continue;
        };
        if is_github_issue && !has_github_binding(profile) {
            continue;
        }
        if is_github_issue
            && !responsible_members.is_empty()
            && !responsible_members.contains(&user_id)
        {
            continue;
        }
        let (skill, matched_skills) = skill_fit(&profile.skills, &issue_text);
        let available = availability(
            profile.open_tasks,
            profile.weighted_load,
            profile.weekly_capacity_hours,
            profile.wip_limit,
            hours_per_task,
        );
        let completed_same_repo = history.get(&user_id).copied().unwrap_or(0);
        let historical = history_score(completed_same_repo);
        let score = matching_score(skill, available, historical);
        let evidence = vec![
            if matched_skills.is_empty() {
                if profile.skills.is_empty() {
                    "未声明技能标签，技能分使用中性值 0.50".to_string()
                } else {
                    "Issue 文本未命中已声明技能，技能分 0.10".to_string()
                }
            } else {
                format!("命中技能：{}", matched_skills.join("、"))
            },
            format!(
                "当前未完成 {} 项，加权负载 {}；WIP {}/{}，每周容量 {} 小时",
                profile.open_tasks,
                profile.weighted_load,
                profile.open_tasks,
                if profile.wip_limit == 0 {
                    "不限".to_string()
                } else {
                    profile.wip_limit.to_string()
                },
                if profile.weekly_capacity_hours == 0 {
                    "不限".to_string()
                } else {
                    profile.weekly_capacity_hours.to_string()
                }
            ),
            format!("近 180 天同仓库完成 {} 项", completed_same_repo),
        ];
        candidates.push(TaskCandidate {
            user_id,
            display_name: profile.display_name.clone(),
            score,
            score_label: format!("{:.1}", score),
            skill_fit: skill,
            availability: available,
            history_score: historical,
            matched_skills,
            evidence,
        });
    }

    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.user_id.cmp(&b.user_id))
    });
    candidates.truncate(limit.min(3));
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_components_are_explainable_and_bounded() {
        let skills = parse_skills("Rust, linux，Rust").unwrap();
        assert_eq!(skills, vec!["Rust", "linux"]);
        let (skill, matched) = skill_fit(&skills, "Linux camera crash");
        assert_eq!(matched, vec!["linux"]);
        assert!((0.7 - skill).abs() < f64::EPSILON);
        assert_eq!(availability(0, 0, 20, 3, 4), 1.0);
        assert_eq!(availability(3, 20, 20, 3, 4), 0.0);
        assert!((history_score(0) - 1.0 / 3.0).abs() < f64::EPSILON);
        assert_eq!(matching_score(1.0, 1.0, 1.0), 100.0);
        assert_eq!(matching_score(0.0, 1.0, 1.0), 0.0);
    }

    #[test]
    fn report_matching_ranks_available_skilled_members_without_assigning() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::db::initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('matching')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute("INSERT INTO projects (name) VALUES ('other team')", [])
            .unwrap();
        let load_project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO users (username,password_hash,display_name,role) VALUES ('alice','x','Alice','user')",
            [],
        )
        .unwrap();
        let alice = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO users (username,password_hash,display_name,role) VALUES ('bob','x','Bob','user')",
            [],
        )
        .unwrap();
        let bob = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO users (username,password_hash,display_name,role) VALUES ('carol','x','Carol','user')",
            [],
        )
        .unwrap();
        let carol = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO users (username,password_hash,display_name,role) VALUES ('dave','x','Dave','user')",
            [],
        )
        .unwrap();
        let dave = conn.last_insert_rowid();
        conn.execute(
            "UPDATE users SET github_login='alice-gh' WHERE id=?1",
            [alice],
        )
        .unwrap();
        conn.execute("UPDATE users SET github_login='bob-gh' WHERE id=?1", [bob])
            .unwrap();
        conn.execute(
            "INSERT INTO project_members (project_id,user_id,role)
             VALUES (?1,?2,'member'),(?1,?3,'member'),(?1,?4,'member')",
            params![project_id, alice, bob, dave],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO github_connectors (name,base_url,token) VALUES ('test','https://api.github.com','x')",
            [],
        )
        .unwrap();
        let connector_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO github_repos (connector_id,project_id,full_name) VALUES (?1,?2,'org/repo')",
            params![connector_id, project_id],
        )
        .unwrap();
        let repo_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id,title,description,source,github_repo_id,github_issue_number,
                                github_issue_url,status,priority)
             VALUES (?1,'Linux camera crash','details','github',?2,1,
                     'https://github.com/org/repo/issues/1','todo','high')",
            params![project_id, repo_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        for _ in 0..5 {
            conn.execute(
                "INSERT INTO tasks (project_id,title,assignee_id,status,priority) VALUES (?1,'load',?2,'todo','urgent')",
                params![load_project_id, bob],
            )
            .unwrap();
        }
        for _ in 0..2 {
            conn.execute(
                "INSERT INTO tasks (project_id,title,assignee_id,status,priority,github_repo_id,completed_at)
                 VALUES (?1,'done',?2,'done','medium',?3,date('now','-1 day'))",
                params![project_id, alice, repo_id],
            )
            .unwrap();
        }
        save_profile(
            &conn,
            alice,
            &ProfileInput {
                skills: vec!["Linux".to_string()],
                weekly_capacity_hours: 40,
                wip_limit: 5,
                notes: String::new(),
            },
        )
        .unwrap();
        save_profile(
            &conn,
            bob,
            &ProfileInput {
                skills: vec!["Linux".to_string()],
                weekly_capacity_hours: 20,
                wip_limit: 3,
                notes: String::new(),
            },
        )
        .unwrap();
        save_profile(
            &conn,
            carol,
            &ProfileInput {
                skills: vec!["Linux".to_string()],
                weekly_capacity_hours: 40,
                wip_limit: 5,
                notes: String::new(),
            },
        )
        .unwrap();
        save_profile(
            &conn,
            dave,
            &ProfileInput {
                skills: vec!["Linux".to_string()],
                weekly_capacity_hours: 40,
                wip_limit: 10,
                notes: String::new(),
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ai_analysis_reports (triggered_by_id,status) VALUES (?1,'ok')",
            [alice],
        )
        .unwrap();
        let report_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO ai_issue_analyses
             (report_id,task_id,action,suggested_priority,score,reason,fingerprint)
             VALUES (?1,?2,'fix_now','high',80,'test','fingerprint')",
            params![report_id, task_id],
        )
        .unwrap();
        let created = generate_for_report(&conn, report_id, 4, 3).unwrap();
        assert_eq!(created, 2);
        let suggestions = suggestions_for_report(&conn, report_id).unwrap();
        assert_eq!(suggestions.len(), 2);
        assert!(
            suggestions
                .iter()
                .all(|suggestion| suggestion.user_id != dave),
            "members without a bound GitHub login must not be suggested for issues"
        );
        assert_eq!(suggestions[0].user_id, alice);
        assert_eq!(suggestions[1].user_id, bob);
        assert_eq!(suggestions[0].rank, 1);
        assert_eq!(suggestions[0].matched_skills, vec!["Linux"]);
        assert!(suggestions[0].score > suggestions[1].score);
        let assignee: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE id=?1",
                [task_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(assignee, None);

        let issue_candidates = suggest_for_task(&conn, task_id, 4, 3).unwrap();
        assert!(
            issue_candidates
                .iter()
                .all(|candidate| candidate.user_id != dave),
            "single-issue matching must also skip unbound members"
        );

        conn.execute(
            "INSERT INTO tasks (project_id,title,description,status,priority)
             VALUES (?1,'Local chore','details','todo','medium')",
            [project_id],
        )
        .unwrap();
        let local_task_id = conn.last_insert_rowid();
        let local_candidates = suggest_for_task(&conn, local_task_id, 4, 3).unwrap();
        assert!(
            local_candidates
                .iter()
                .any(|candidate| candidate.user_id == dave),
            "a task that is not a GitHub issue may still go to an unbound member"
        );

        // Configuring a responsible team narrows issue candidates to that team.
        conn.execute(
            "UPDATE project_members SET responsible=1 WHERE project_id=?1 AND user_id=?2",
            params![project_id, alice],
        )
        .unwrap();
        let created = generate_for_report(&conn, report_id, 4, 3).unwrap();
        assert_eq!(created, 1);
        let suggestions = suggestions_for_report(&conn, report_id).unwrap();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].user_id, alice);
        let issue_candidates = suggest_for_task(&conn, task_id, 4, 3).unwrap();
        assert!(!issue_candidates.is_empty());
        assert!(
            issue_candidates
                .iter()
                .all(|candidate| candidate.user_id == alice),
            "issue candidates must stay inside the responsible team"
        );
        let local_candidates = suggest_for_task(&conn, local_task_id, 4, 3).unwrap();
        assert!(
            local_candidates
                .iter()
                .any(|candidate| candidate.user_id == bob),
            "local tasks still consider every project member"
        );
    }
}
