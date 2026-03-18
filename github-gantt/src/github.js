/**
 * GitHub REST API v3 client.
 * All calls require a Personal Access Token (PAT) with `repo` scope.
 */

const BASE = 'https://api.github.com';

async function ghFetch(path, token, options = {}) {
    const res = await fetch(`${BASE}${path}`, {
        ...options,
        headers: {
            Authorization: `Bearer ${token}`,
            Accept: 'application/vnd.github+json',
            'X-GitHub-Api-Version': '2022-11-28',
            'Content-Type': 'application/json',
            ...(options.headers || {}),
        },
    });

    if (!res.ok) {
        let message = res.statusText;
        try {
            const body = await res.json();
            message = body.message || message;
        } catch { /* ignore */ }
        throw new Error(`GitHub ${res.status}: ${message}`);
    }

    if (res.status === 204) return null;
    return res.json();
}

/**
 * Helper for GraphQL queries (used for Projects v2 API).
 */
async function ghGraphQL(query, token, variables = {}) {
    const res = await fetch('https://api.github.com/graphql', {
        method: 'POST',
        headers: {
            Authorization: `Bearer ${token}`,
            'Content-Type': 'application/json',
        },
        body: JSON.stringify({ query, variables }),
    });

    if (!res.ok) {
        throw new Error(`GitHub GraphQL error: ${res.statusText}`);
    }

    const data = await res.json();
    if (data.errors) {
        throw new Error(`GitHub GraphQL error: ${data.errors[0]?.message || 'Unknown error'}`);
    }

    return data.data;
}

/**
 * Get the global node ID and linked repositories for a GitHub project.
 */
export async function getProjectInfo(orgName, projectNumber, token) {
    const query = `
        query GetProject($org: String!, $projectNum: Int!) {
            organization(login: $org) {
                projectV2(number: $projectNum) {
                    id
                    title
                    repositories(first: 10) {
                        nodes {
                            name
                            nameWithOwner
                        }
                    }
                }
            }
        }
    `;

    const data = await ghGraphQL(query, token, { org: orgName, projectNum: parseInt(projectNumber, 10) });
    
    if (!data?.organization?.projectV2) {
        throw new Error('Project not found. Verify org name and project number.');
    }
    
    const project = data.organization.projectV2;
    const repos = project.repositories?.nodes || [];
    
    return {
        nodeId: project.id,
        title: project.title,
        repos: repos,
    };
}

/**
 * Fetch comments for a specific issue.
 */
export async function fetchIssueComments(owner, repo, token, issueNumber) {
    const owner_enc = encodeURIComponent(owner);
    const repo_enc = encodeURIComponent(repo);
    const comments = [];
    let page = 1;

    while (true) {
        const batch = await ghFetch(
            `/repos/${owner_enc}/${repo_enc}/issues/${issueNumber}/comments?per_page=100&page=${page}`,
            token,
        );
        comments.push(...batch);
        if (batch.length < 100) break;
        page++;
    }

    return comments;
}

/**
 * Fetch all (open + closed) issues for a repo, filtering out pull requests.
 * Handles pagination automatically.
 */
export async function fetchAllIssues(owner, repo, token) {
    const issues = [];
    let page = 1;

    while (true) {
        const owner_enc = encodeURIComponent(owner);
        const repo_enc = encodeURIComponent(repo);
        const batch = await ghFetch(
            `/repos/${owner_enc}/${repo_enc}/issues?state=all&per_page=100&page=${page}`,
            token,
        );
        // GitHub issues endpoint also returns PRs; filter them out.
        const onlyIssues = batch.filter((i) => !i.pull_request);
        issues.push(...onlyIssues);
        if (batch.length < 100) break;
        page++;
    }

    return issues;
}

/**
 * Fetch all issue numbers that belong to a GitHub Project v2.
 * Returns a Set of issue numbers as strings.
 * @param {string} projectNodeId - The global node ID of the project
 * @param {string} token - GitHub API token
 */
export async function fetchProjectIssueNumbers(projectNodeId, token) {
    const issueNumbers = new Set();
    let hasNextPage = true;
    let endCursor = null;

    while (hasNextPage) {
        const query = `
            query GetProjectIssues($projectId: ID!, $after: String) {
                node(id: $projectId) {
                    ... on ProjectV2 {
                        items(first: 100, after: $after) {
                            pageInfo {
                                hasNextPage
                                endCursor
                            }
                            nodes {
                                content {
                                    ... on Issue {
                                        number
                                        repository {
                                            nameWithOwner
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        `;

        const data = await ghGraphQL(query, token, { projectId: projectNodeId, after: endCursor });
        
        if (!data?.node?.items) {
            break;
        }

        for (const item of data.node.items.nodes || []) {
            if (item.content?.number) {
                issueNumbers.add(String(item.content.number));
            }
        }

        hasNextPage = data.node.items.pageInfo.hasNextPage;
        endCursor = data.node.items.pageInfo.endCursor;
    }

    return issueNumbers;
}

/**
 * Fetch all labels defined in a repo.
 */
export async function fetchRepoLabels(owner, repo, token) {
    const owner_enc = encodeURIComponent(owner);
    const repo_enc  = encodeURIComponent(repo);
    const labels = [];
    let page = 1;
    while (true) {
        const batch = await ghFetch(
            `/repos/${owner_enc}/${repo_enc}/labels?per_page=100&page=${page}`,
            token,
        );
        labels.push(...batch);
        if (batch.length < 100) break;
        page++;
    }
    return labels;
}

/**
 * Replace all labels on an issue (PUT /repos/.../issues/N/labels).
 * @param {string[]} labelNames  Array of label name strings.
 */
export function updateIssueLabels(owner, repo, token, issueNumber, labelNames) {
    const owner_enc = encodeURIComponent(owner);
    const repo_enc  = encodeURIComponent(repo);
    return ghFetch(
        `/repos/${owner_enc}/${repo_enc}/issues/${issueNumber}/labels`,
        token,
        {
            method: 'PUT',
            body: JSON.stringify({ labels: labelNames }),
        },
    );
}

/**
 * PATCH an issue's body (to store Gantt metadata).
 */
export function updateIssueBody(owner, repo, token, issueNumber, newBody) {
    const owner_enc = encodeURIComponent(owner);
    const repo_enc = encodeURIComponent(repo);
    return ghFetch(
        `/repos/${owner_enc}/${repo_enc}/issues/${issueNumber}`,
        token,
        {
            method: 'PATCH',
            body: JSON.stringify({ body: newBody }),
        },
    );
}

/**
 * Build a Map of sub-issue number (string) → parent issue number (string).
 * Uses two strategies:
 *  1. Check issue.parent / issue.parent_issue fields (GitHub sub-issues REST API).
 *  2. For issues with sub_issues_summary.total > 0, call the sub-issues endpoint.
 * Errors are swallowed silently — repos that don't use sub-issues just return an empty map.
 */
export async function fetchParentMap(owner, repo, token, issues) {
    const parentMap = new Map();
    const owner_enc = encodeURIComponent(owner);
    const repo_enc  = encodeURIComponent(repo);
    const issueNums = new Set(issues.map((i) => String(i.number)));

    // Strategy 1 — direct parent field returned by newer GitHub API versions
    for (const issue of issues) {
        const parentNum = issue.parent?.number ?? issue.parent_issue?.number ?? null;
        if (parentNum != null) {
            parentMap.set(String(issue.number), String(parentNum));
        }
    }

    // Strategy 2 — fetch sub-issues list for each parent issue
    const parentIssues = issues.filter((i) => (i.sub_issues_summary?.total ?? 0) > 0);
    await Promise.all(
        parentIssues.map(async (parent) => {
            try {
                const children = await ghFetch(
                    `/repos/${owner_enc}/${repo_enc}/issues/${parent.number}/sub_issues`,
                    token,
                );
                if (Array.isArray(children)) {
                    for (const child of children) {
                        const childId = String(child.number);
                        if (issueNums.has(childId) && !parentMap.has(childId)) {
                            parentMap.set(childId, String(parent.number));
                        }
                    }
                }
            } catch {
                // Sub-issues API unavailable or not used — skip silently.
            }
        }),
    );

    return parentMap;
}

/**
 * Add a sub-issue (child) to a parent issue via GitHub's sub-issues API.
 * Requires the child issue's GraphQL node_id (available as issue.node_id).
 * Best-effort — callers should catch errors.
 */
export function addSubIssue(owner, repo, token, parentNumber, childIssueId) {
    const owner_enc = encodeURIComponent(owner);
    const repo_enc  = encodeURIComponent(repo);
    return ghFetch(
        `/repos/${owner_enc}/${repo_enc}/issues/${parentNumber}/sub_issues`,
        token,
        {
            method: 'POST',
            body: JSON.stringify({ sub_issue_id: childIssueId }),
        },
    );
}

/**
 * Validate that the token can access the given repo by reading its metadata.
 * If projectId is provided, fetch project details instead.
 */
export async function validateRepo(owner, repo, token, projectId) {
    if (projectId) {
        // Validate project access via getProjectInfo
        const projectInfo = await getProjectInfo(owner, projectId, token);
        return { full_name: `${owner}/${projectInfo.title}`, projectId };
    } else {
        const owner_enc = encodeURIComponent(owner);
        const repo_enc = encodeURIComponent(repo);
        return ghFetch(`/repos/${owner_enc}/${repo_enc}`, token);
    }
}

/**
 * Fetch project custom field dates (Start Date and End Date) for all issues in a project.
 * Returns a Map<issueNumber, {start?: string, end?: string}>
 * @param {string} projectNodeId - The global node ID of the project
 * @param {string} token - GitHub API token
 */
export async function fetchProjectDates(projectNodeId, token) {
    const issueDates = new Map();
    let hasNextPage = true;
    let endCursor = null;

    while (hasNextPage) {
        const query = `
            query GetProjectDates($projectId: ID!, $after: String) {
                node(id: $projectId) {
                    ... on ProjectV2 {
                        fields(first: 20) {
                            nodes {
                                ... on ProjectV2Field {
                                    id
                                    name
                                }
                                ... on ProjectV2IterationField {
                                    id
                                    name
                                }
                                ... on ProjectV2SingleSelectField {
                                    id
                                    name
                                }
                            }
                        }
                        items(first: 100, after: $after) {
                            pageInfo {
                                hasNextPage
                                endCursor
                            }
                            nodes {
                                id
                                content {
                                    ... on Issue {
                                        number
                                    }
                                }
                                fieldValues(first: 20) {
                                    nodes {
                                        ... on ProjectV2ItemFieldDateValue {
                                            field {
                                                ... on ProjectV2Field {
                                                    name
                                                }
                                            }
                                            date
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        `;

        const data = await ghGraphQL(query, token, { projectId: projectNodeId, after: endCursor });
        
        if (!data?.node?.items) {
            break;
        }

        for (const item of data.node.items.nodes || []) {
            if (item.content?.number) {
                const issueNum = String(item.content.number);
                const dates = {};

                for (const fieldValue of item.fieldValues?.nodes || []) {
                    const fieldName = fieldValue.field?.name || '';
                    const dateVal = fieldValue.date;
                    
                    if (dateVal) {
                        if (fieldName.toLowerCase().includes('start')) {
                            dates.start = dateVal;
                        } else if (fieldName.toLowerCase().includes('end')) {
                            dates.end = dateVal;
                        }
                    }
                }

                if (Object.keys(dates).length > 0) {
                    issueDates.set(issueNum, dates);
                }
            }
        }

        hasNextPage = data.node.items.pageInfo.hasNextPage;
        endCursor = data.node.items.pageInfo.endCursor;
    }

    return issueDates;
}

/**
 * Update project item date field values via GraphQL mutation.
 * Finds or creates the Start Date and End Date fields and updates them for the given issue.
 * @param {string} projectNodeId - The global node ID of the project
 * @param {string} issueNodeId - The global node ID of the issue
 * @param {string} startDate - Start date in YYYY-MM-DD format
 * @param {string} endDate - End date in YYYY-MM-DD format
 * @param {string} token - GitHub API token
 */
export async function updateProjectDates(projectNodeId, issueNodeId, startDate, endDate, token) {
    // First, fetch the project's field structure to get field IDs
    const fieldsQuery = `
        query GetProjectFields($projectId: ID!) {
            node(id: $projectId) {
                ... on ProjectV2 {
                    fields(first: 50) {
                        nodes {
                            ... on ProjectV2Field {
                                id
                                name
                            }
                        }
                    }
                }
            }
        }
    `;

    const fieldsData = await ghGraphQL(fieldsQuery, token, { projectId: projectNodeId });
    const fields = fieldsData?.node?.fields?.nodes || [];
    
    let startFieldId = null;
    let endFieldId = null;

    for (const field of fields) {
        if (field.name && field.name.toLowerCase().includes('start')) {
            startFieldId = field.id;
        } else if (field.name && field.name.toLowerCase().includes('end')) {
            endFieldId = field.id;
        }
    }

    if (!startFieldId || !endFieldId) {
        throw new Error('Project does not have Start Date and End Date fields');
    }

    // Get the project item ID for this issue
    const itemQuery = `
        query GetProjectItem($projectId: ID!, $contentId: ID!) {
            node(id: $projectId) {
                ... on ProjectV2 {
                    items(first: 100, filter: {archived: false}) {
                        nodes {
                            id
                            content {
                                ... on Issue {
                                    id
                                }
                            }
                        }
                    }
                }
            }
        }
    `;

    const itemData = await ghGraphQL(itemQuery, token, { projectId: projectNodeId, contentId: issueNodeId });
    let projectItemId = null;

    for (const item of itemData?.node?.items?.nodes || []) {
        if (item.content?.id === issueNodeId) {
            projectItemId = item.id;
            break;
        }
    }

    if (!projectItemId) {
        throw new Error('Issue not found in project');
    }

    // Update the date fields using mutations
    const updateMutation = `
        mutation UpdateProjectDates(
            $projectId: ID!
            $itemId: ID!
            $startFieldId: ID!
            $endFieldId: ID!
            $startValue: ProjectV2FieldValue!
            $endValue: ProjectV2FieldValue!
        ) {
            startResult: updateProjectV2ItemFieldValue(
                input: {
                    projectId: $projectId
                    itemId: $itemId
                    fieldId: $startFieldId
                    value: $startValue
                }
            ) {
                projectV2Item {
                    id
                }
            }
            endResult: updateProjectV2ItemFieldValue(
                input: {
                    projectId: $projectId
                    itemId: $itemId
                    fieldId: $endFieldId
                    value: $endValue
                }
            ) {
                projectV2Item {
                    id
                }
            }
        }
    `;

    const variables = {
        projectId: projectNodeId,
        itemId: projectItemId,
        startFieldId: startFieldId,
        endFieldId: endFieldId,
        startValue: { date: startDate },
        endValue: { date: endDate },
    };

    await ghGraphQL(updateMutation, token, variables);
}
