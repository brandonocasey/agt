use serde_json::Value;

use super::Gitlab;
use crate::core::error::{Error, Result, fail};
use crate::forge::issue::{IssueHierarchy, parent_subject};
use crate::forge::service::{IssueSubject, Request, Service, Var};
use crate::forge::transport::GraphqlPager;
use crate::store::model::Forge;

const QUERY: &str = "query IssueHierarchy($path:ID!,$iid:String!,$after:String){project(fullPath:$path){workItems(first:1,iid:$iid){nodes{id iid webUrl workItemType{name} widgets{type ... on WorkItemWidgetHierarchy{parent{id iid project{fullPath}} children(first:100,after:$after){nodes{id iid project{fullPath}} pageInfo{hasNextPage endCursor}}}}}}}}";

impl Gitlab {
    fn hierarchy_page(&self, subject: IssueSubject) -> Result<Option<Value>> {
        work_item(
            &self
                .transport()
                .json(&Request::graphql(hierarchy_vars(subject)))?,
        )
    }

    pub(super) fn fetch_hierarchy(&self, subject: IssueSubject) -> Result<Option<IssueHierarchy>> {
        let mut result = IssueHierarchy::default();
        let mut pager = GraphqlPager::new(
            self.transport(),
            Forge::Gitlab,
            "after",
            hierarchy_vars(subject),
        )
        .cursor_before(2);
        loop {
            let Some(item) = work_item(&pager.read()?)? else {
                if pager.started() {
                    return fail("GitLab work item disappeared while reading its hierarchy");
                }
                return Ok(None);
            };
            let kind = item
                .pointer("/workItemType/name")
                .and_then(Value::as_str)
                .filter(|kind| !kind.is_empty())
                .ok_or_else(|| Error("GitLab work item has no type".into()))?;
            result.task = kind == "Task";
            let widgets = item["widgets"]
                .as_array()
                .ok_or_else(|| Error("GitLab work item has no hierarchy widget".into()))?;
            let Some(widget) = widgets.iter().find(|widget| widget["type"] == "HIERARCHY") else {
                if !matches!(kind, "Issue" | "Task") && !pager.started() {
                    return Ok(Some(result));
                }
                return fail("GitLab work item has no hierarchy widget");
            };
            result.parent = if !result.task || widget["parent"].is_null() {
                None
            } else {
                Some(work_item_key(&widget["parent"])?)
            };
            let children = widget
                .pointer("/children/nodes")
                .and_then(Value::as_array)
                .ok_or_else(|| Error("GitLab hierarchy has no children list".into()))?;
            for child in children {
                result.children.push(work_item_key(child)?);
            }
            if !pager.advance(&widget["children"])? {
                return Ok(Some(result));
            }
        }
    }

    pub(super) fn parent_request(
        &self,
        subject: IssueSubject,
        parent: Option<&str>,
        _previous: Option<&str>,
    ) -> Result<Request> {
        let child = self
            .hierarchy_page(subject)?
            .ok_or_else(|| Error("GitLab child is no longer available".into()))?;
        if child.pointer("/workItemType/name").and_then(Value::as_str) != Some("Task") {
            return fail(
                "GitLab children must be Tasks; convert the Issue to a Task on GitLab, then run `agt issue sync`",
            );
        }
        let id = child["id"]
            .as_str()
            .ok_or_else(|| Error("GitLab work item has no id".into()))?;
        let mut vars = vec![Var::text("child", id)];
        if let Some(parent) = parent {
            let parent = self
                .hierarchy_page(parent_subject(parent, subject.repo)?)?
                .ok_or_else(|| Error("GitLab parent is no longer available".into()))?;
            if parent.pointer("/workItemType/name").and_then(Value::as_str) != Some("Issue") {
                return fail("a GitLab Task needs an Issue as its parent");
            }
            vars.push(Var::text(
                "parent",
                parent["id"]
                    .as_str()
                    .ok_or_else(|| Error("GitLab parent has no id".into()))?,
            ));
        } else {
            vars.push(Var::typed("parent", "null"));
        }
        vars.push(Var::text("query", "mutation IssueParent($child:WorkItemID!,$parent:WorkItemID){workItemUpdate(input:{id:$child,hierarchyWidget:{parentId:$parent}}){errors workItem{id iid}}}"));
        Ok(Request::graphql(vars))
    }
}

fn hierarchy_vars(subject: IssueSubject) -> Vec<Var> {
    vec![
        Var::text("path", subject.repo),
        Var::text("iid", subject.number.to_string()),
        Var::text("query", QUERY),
    ]
}

/// The work item a hierarchy reply holds, if the host found one.
fn work_item(response: &Value) -> Result<Option<Value>> {
    let nodes = response
        .pointer("/data/project/workItems/nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| Error("GitLab returned no work items list".into()))?;
    Ok(nodes.first().cloned())
}

fn work_item_key(item: &Value) -> Result<String> {
    let repo = item
        .pointer("/project/fullPath")
        .and_then(Value::as_str)
        .filter(|repo| !repo.is_empty())
        .ok_or_else(|| Error("GitLab related work item has no project".into()))?;
    let iid = item["iid"]
        .as_str()
        .and_then(|iid| iid.parse::<u64>().ok())
        .or_else(|| item["iid"].as_u64())
        .filter(|iid| *iid > 0)
        .ok_or_else(|| Error("GitLab related work item has no iid".into()))?;
    Ok(format!("{}#{iid}", repo.to_ascii_lowercase()))
}
