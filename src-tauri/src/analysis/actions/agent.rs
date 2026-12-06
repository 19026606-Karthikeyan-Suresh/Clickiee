//! "Let my connected tools do this": a plan of MCP tool calls that runs only
//! after the user approves the exact plan.

use crate::{
    analysis::{Action, ActionId, Offer, Outcome, Payload, pipeline::Job, registry::Running},
    services::{ai, mcp},
};
use serde_json::json;
use uuid::Uuid;

pub struct Agent;

impl Action for Agent {
    fn id(&self) -> ActionId {
        ActionId::Agent
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        (payload.tools && !payload.request.trim().is_empty()).then(|| Offer {
            action: ActionId::Agent,
            label: "Let my connected tools do this".into(),
            detail: "You'll approve each step before anything runs.".into(),
            rank: 20,
            style: None,
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            if job.request.is_empty() {
                return Err("Describe the task you want your tools to do.".into());
            }
            if job.settings.servers.is_empty() {
                return Err("Connect a tool server in Settings first.".into());
            }
            let mut tools = Vec::new();
            for server in &job.settings.servers {
                if !job.host.current() {
                    return Err("This capture has expired.".into());
                }
                let mut client = mcp::Session::start(server).await?;
                tools.extend(client.list(&server.name).await?);
            }
            tools.truncate(80);
            let result = ai::plan(job.settings, job.context, job.request, &json!(tools)).await?;
            let mut plan: mcp::Plan = serde_json::from_value(result)
                .map_err(|_| "Ollama returned an invalid tool plan.")?;
            if plan.steps.is_empty() || plan.steps.len() > 6 {
                return Err("Ollama did not propose an actionable plan.".into());
            }
            for step in &mut plan.steps {
                if !step.arguments.is_object()
                    || !tools
                        .iter()
                        .any(|tool| tool.server == step.server && tool.tool == step.tool)
                {
                    return Err(
                        "The plan references an unregistered tool or malformed arguments.".into(),
                    );
                }
                step.arguments = mcp::scrub_value(std::mem::take(&mut step.arguments));
            }
            Ok(Outcome::Agent {
                id: Uuid::new_v4(),
                plan,
            })
        })
    }
}
