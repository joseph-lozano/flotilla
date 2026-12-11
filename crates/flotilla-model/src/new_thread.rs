//! What a new thread starts with, picked from the words an assistant (`flotilla mcp`'s
//! `start_thread`) or an agent on the server (its `new_thread` tool) names it by: the agent and
//! model, the effort, the project and the machine size. Both start threads the same way, so
//! they pick them the same way.

use flotilla_proto::{Catalog, MACHINE_TYPES, Model, Project, Provider};

/// Whether `name` names agent `p`: its key, its command's name or one of its aliases.
pub fn agent_is(p: &Provider, name: &str) -> bool {
    p.key.eq_ignore_ascii_case(name)
        || p.cli_name
            .as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(name))
        || p.aliases.iter().any(|a| a.eq_ignore_ascii_case(name))
}

/// The agent and model `model` (its id or SDK id) names in the catalog: on `agent` if given,
/// else on the agent boat lists first that runs it (Claude's models on claude-code, OpenAI's on
/// codex). `None`: no such model.
pub fn pick_model<'a>(
    catalog: &'a Catalog,
    agent: Option<&str>,
    model: &str,
) -> Option<(&'a Provider, &'a Model)> {
    let is = |m: &Model| {
        m.id.eq_ignore_ascii_case(model)
            || m.sdk_id
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(model))
    };
    let mut found: Vec<(&Provider, &Model)> = catalog
        .providers
        .iter()
        .filter(|p| agent.is_none_or(|n| agent_is(p, n)))
        .flat_map(|p| p.models.iter().filter(|m| is(m)).map(move |m| (p, m)))
        .collect();
    found.sort_by_key(|(p, _)| p.order);
    found.first().copied()
}

/// The effort `effort` names for `model`, as the catalog spells it; `None` (none asked for):
/// the model's default, chosen when the thread starts.
pub fn pick_effort(model: &Model, effort: Option<&str>) -> Result<Option<String>, String> {
    match (effort, &model.effort) {
        (None, _) => Ok(None),
        (Some(e), Some(o)) => o
            .supported
            .iter()
            .find(|s| s.eq_ignore_ascii_case(e))
            .map(|s| Some(s.clone()))
            .ok_or_else(|| {
                format!(
                    "{} takes effort {}, not {e:?}",
                    model.id,
                    o.supported.join(", ")
                )
            }),
        (Some(_), None) => Err(format!(
            "{} has no effort setting: leave effort out",
            model.id
        )),
    }
}

/// The project `q` names: its id, owner/repo (or its GitHub URL), or its repo's name alone if
/// only one has it. `hint` follows "No project …" to say where the projects are listed.
pub fn pick_project<'a>(
    projects: &'a [Project],
    q: &str,
    hint: &str,
) -> Result<&'a Project, String> {
    let q = q
        .trim()
        .trim_start_matches("https://github.com/")
        .trim_end_matches('/');
    let mut found: Vec<&Project> = projects
        .iter()
        .filter(|p| p.id == q || p.full_name().eq_ignore_ascii_case(q))
        .collect();
    if found.is_empty() {
        found = projects
            .iter()
            .filter(|p| p.repo.eq_ignore_ascii_case(q))
            .collect();
    }
    match found[..] {
        [one] => Ok(one),
        [] => Err(format!("No project {q:?}: {hint}")),
        _ => Err(format!(
            "{q:?} could be {}: give owner/repo",
            found
                .iter()
                .map(|p| p.full_name())
                .collect::<Vec<_>>()
                .join(" or ")
        )),
    }
}

/// boat's name for the machine size `name` names: boat's own (`small`, `default`, `large`,
/// `xlarge`) or what Flotilla calls it (Small, Medium, Large, XL).
pub fn pick_machine_size(name: &str) -> Result<&'static str, String> {
    let name = name.trim();
    MACHINE_TYPES
        .iter()
        .find(|(id, label, _)| id.eq_ignore_ascii_case(name) || label.eq_ignore_ascii_case(name))
        .map(|(id, _, _)| *id)
        .ok_or_else(|| {
            format!(
                "No machine size {name:?}: it's one of {}",
                MACHINE_TYPES
                    .iter()
                    .map(|(_, label, about)| format!("{} ({about})", label.to_lowercase()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../m0-samples/provider-models.json"
        ))
        .unwrap();
        Catalog::from_value(&serde_json::from_str(&raw).unwrap()).unwrap()
    }

    #[test]
    fn a_model_on_the_agent_named_or_the_first_listed() {
        let c = catalog();
        let first = c.providers.iter().min_by_key(|p| p.order).unwrap();
        let m = &first.models[0];
        let (p, picked) = pick_model(&c, None, &m.id.to_uppercase()).unwrap();
        assert_eq!(
            (p.key.as_str(), picked.id.as_str()),
            (first.key.as_str(), m.id.as_str())
        );
        assert!(pick_model(&c, Some(&first.key), &m.id).is_some());
        assert!(pick_model(&c, None, "no-such-model").is_none());
        assert!(pick_model(&c, Some("no-such-agent"), &m.id).is_none());
    }

    #[test]
    fn an_effort_the_model_takes() {
        let c = catalog();
        let with = c
            .providers
            .iter()
            .flat_map(|p| &p.models)
            .find(|m| m.effort.is_some())
            .unwrap();
        let e = &with.effort.as_ref().unwrap().supported[0];
        assert_eq!(
            pick_effort(with, Some(&e.to_uppercase())),
            Ok(Some(e.clone()))
        );
        assert_eq!(pick_effort(with, None), Ok(None));
        assert!(
            pick_effort(with, Some("ludicrous"))
                .unwrap_err()
                .contains("takes effort")
        );
        let without = Model {
            effort: None,
            ..with.clone()
        };
        assert!(
            pick_effort(&without, Some(e))
                .unwrap_err()
                .contains("no effort setting")
        );
    }

    #[test]
    fn a_project_by_id_full_name_url_or_repo() {
        let p = |id: &str, owner: &str, repo: &str| Project {
            id: id.into(),
            owner: owner.into(),
            repo: repo.into(),
            default_branch: "main".into(),
            environment_name: format!("{owner}-{repo}"),
            created_at: String::new(),
            template_sandbox_id: None,
            template_sha: None,
            template_built_at: None,
            prev_template_sandbox_id: None,
            head_sha: None,
            head_etag: None,
            checked_at: None,
            machine_type: None,
        };
        let all = [
            p("p1", "acme", "web"),
            p("p2", "acme", "api"),
            p("p3", "other", "api"),
        ];
        for q in [
            "p1",
            "acme/web",
            "Acme/Web",
            "https://github.com/acme/web/",
            "web",
        ] {
            assert_eq!(pick_project(&all, q, "hint").unwrap().id, "p1", "{q}");
        }
        assert_eq!(
            pick_project(&all, "api", "hint").unwrap_err(),
            "\"api\" could be acme/api or other/api: give owner/repo"
        );
        assert_eq!(
            pick_project(&all, "nope", "list_projects gives them").unwrap_err(),
            "No project \"nope\": list_projects gives them"
        );
    }

    #[test]
    fn a_machine_size_by_boats_name_or_ours() {
        for (name, id) in [
            ("small", "small"),
            ("Medium", "default"),
            ("default", "default"),
            ("XL", "xlarge"),
            ("xlarge", "xlarge"),
        ] {
            assert_eq!(pick_machine_size(name), Ok(id), "{name}");
        }
        assert!(
            pick_machine_size("huge")
                .unwrap_err()
                .starts_with("No machine size \"huge\": it's one of small")
        );
    }
}
