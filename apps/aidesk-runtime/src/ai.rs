use super::{RuntimeClient, print_json};
use aidesk_runtime::{Provider, SendOptions};
use anyhow::{Context, Result};
use uuid::Uuid;

#[derive(clap::Args)]
pub struct Args {
    #[arg(long)]
    device: Option<String>,
    #[arg(long, requires = "device")]
    expected_endpoint_id: Option<String>,
    #[command(subcommand)]
    command: Command,
}
#[derive(clap::Args)]
struct Target {
    project_id: String,
    session_id: String,
}
#[derive(clap::Subcommand)]
enum Command {
    Providers,
    Models {
        #[arg(long)]
        provider: Provider,
        #[arg(long)]
        refresh: bool,
    },
    Configure {
        #[command(flatten)]
        target: Target,
        #[arg(long, conflicts_with = "clear_model")]
        model: Option<String>,
        #[arg(long)]
        clear_model: bool,
        #[arg(long, conflicts_with = "clear_reasoning_effort")]
        reasoning_effort: Option<String>,
        #[arg(long)]
        clear_reasoning_effort: bool,
    },
    Send {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        provider: Option<Provider>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reasoning_effort: Option<String>,
        #[arg(long)]
        turn_id: Option<Uuid>,
        /// Prompt text. Omit to read from standard input.
        text: Option<String>,
    },
    Events {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value_t = 0)]
        after_seq: u64,
        #[arg(long, default_value_t = 0)]
        wait_ms: u64,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    Status(Target),
    Cancel {
        #[command(flatten)]
        target: Target,
        turn_id: Uuid,
    },
}
impl Args {
    pub async fn run(self, client: &RuntimeClient) -> Result<()> {
        let mut ai = client.ai(self.device.as_deref());
        if let Some(id) = &self.expected_endpoint_id {
            ai = ai.expect_endpoint(id)
        }
        match self.command {
            Command::Providers => print_json(ai.providers().await?),
            Command::Models { provider, refresh } => {
                print_json(ai.models(provider, refresh).await?)
            }
            Command::Configure {
                target,
                model,
                clear_model,
                reasoning_effort,
                clear_reasoning_effort,
            } => print_json(
                ai.session(&target.project_id, &target.session_id)
                    .configure(aidesk_runtime::ConfigPatch {
                        model: model.map(Some).or(clear_model.then_some(None)),
                        reasoning_effort: reasoning_effort
                            .map(Some)
                            .or(clear_reasoning_effort.then_some(None)),
                    })
                    .await?,
            ),
            Command::Send {
                target,
                provider,
                model,
                reasoning_effort,
                turn_id,
                text,
            } => {
                use std::io::{IsTerminal, Read};
                let text = if let Some(text) = text {
                    text
                } else {
                    anyhow::ensure!(
                        !std::io::stdin().is_terminal(),
                        "Provide text or pipe a prompt to stdin"
                    );
                    let mut buf = String::new();
                    std::io::stdin().take(65537).read_to_string(&mut buf)?;
                    anyhow::ensure!(buf.len() <= 65536, "Prompt exceeds IPC limit");
                    buf
                };
                let turn_id = turn_id.unwrap_or_else(Uuid::new_v4);
                let turn = ai
                    .session(&target.project_id, &target.session_id)
                    .send(
                        &text,
                        SendOptions {
                            turn_id,
                            provider,
                            model,
                            reasoning_effort,
                        },
                    )
                    .await
                    .with_context(|| format!("AI turn {turn_id}"))?;
                print_json(turn)
            }
            Command::Events {
                target,
                after_seq,
                wait_ms,
                limit,
            } => print_json(
                ai.session(&target.project_id, &target.session_id)
                    .events_page(after_seq, wait_ms, limit)
                    .await?,
            ),
            Command::Status(t) => {
                print_json(ai.session(&t.project_id, &t.session_id).status().await?)
            }
            Command::Cancel { target, turn_id } => print_json(
                ai.session(&target.project_id, &target.session_id)
                    .cancel(&turn_id)
                    .await?,
            ),
        }
    }
}
