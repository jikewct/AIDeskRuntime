use super::{RuntimeClient, print_json};
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {
    /// Target device code (default: this Host).
    #[arg(long)]
    device: Option<String>,
    #[command(subcommand)]
    command: Command,
}
#[derive(clap::Subcommand)]
enum Command {
    Open {
        path: String,
    },
    List,
    Get {
        project_id: String,
    },
    Rename {
        project_id: String,
        name: String,
    },
    Remove {
        project_id: String,
    },

    #[command(subcommand)]
    Session(Session),
}
#[derive(clap::Subcommand)]
enum Session {
    Create {
        project_id: String,
        #[arg(long)]
        title: Option<String>,
    },
    List {
        project_id: String,
    },
    Get {
        project_id: String,
        session_id: String,
    },
    Rename {
        project_id: String,
        session_id: String,
        title: String,
    },
    Remove {
        project_id: String,
        session_id: String,
    },
}
impl Args {
    pub async fn run(self, host: &RuntimeClient) -> Result<()> {
        let client = host.projects(self.device.as_deref());
        match self.command {
            Command::Open { path } => print_json(client.open(&path).await?),
            Command::List => print_json(client.list().await?),
            Command::Get { project_id } => print_json(client.get(&project_id).await?),
            Command::Rename { project_id, name } => {
                print_json(client.rename(&project_id, &name).await?)
            }
            Command::Remove { project_id } => print_json(client.remove(&project_id).await?),

            Command::Session(command) => match command {
                Session::Create { project_id, title } => {
                    print_json(client.create_session(&project_id, title.as_deref()).await?)
                }
                Session::List { project_id } => {
                    print_json(client.list_sessions(&project_id).await?)
                }
                Session::Get {
                    project_id,
                    session_id,
                } => print_json(client.get_session(&project_id, &session_id).await?),
                Session::Rename {
                    project_id,
                    session_id,
                    title,
                } => print_json(
                    client
                        .rename_session(&project_id, &session_id, &title)
                        .await?,
                ),
                Session::Remove {
                    project_id,
                    session_id,
                } => print_json(client.remove_session(&project_id, &session_id).await?),
            },
        }
    }
}
