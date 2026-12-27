use crate::{AiSession, Project, RuntimeClient};
use aidesk_rc::{
    LobbyDirectory,
    embedded::{LobbyPanel, egui},
};
use std::sync::{Arc, Mutex, RwLock};
use tokio::runtime::Handle;
mod chat;

#[derive(Default)]
struct Panel {
    // Keep the device code paired with the identity shown in the directory.
    target: Option<(String, String)>,
    path: String,
    projects: Vec<Project>,
    selected: Option<String>,
    sessions: Vec<AiSession>,
    chat: Option<chat::View>,
    error: Option<String>,
    busy: bool,
    loaded: bool,
}

enum Action {
    Refresh,
    Open(String),
    Select(String),
    Create(String),
}
enum Update {
    Projects(Vec<Project>),
    Sessions(String, Vec<AiSession>),
}

async fn run(
    client: RuntimeClient,
    target: Option<(String, String)>,
    action: Action,
) -> anyhow::Result<Update> {
    let projects = match &target {
        Some((code, id)) => client.projects(Some(code)).expect_endpoint(id),
        None => client.projects(None),
    };
    match action {
        Action::Refresh => Ok(Update::Projects(projects.list().await?)),
        Action::Open(path) => {
            projects.open(&path).await?;
            Ok(Update::Projects(projects.list().await?))
        }
        Action::Select(id) => Ok(Update::Sessions(
            id.clone(),
            projects.list_sessions(&id).await?,
        )),
        Action::Create(id) => {
            projects.create_session(&id, None).await?;
            Ok(Update::Sessions(
                id.clone(),
                projects.list_sessions(&id).await?,
            ))
        }
    }
}

pub(super) fn panel(
    runtime: Handle,
    client: RuntimeClient,
    directory: Arc<RwLock<LobbyDirectory>>,
) -> LobbyPanel {
    let state = Arc::new(Mutex::new(Panel::default()));
    Arc::new(move |ui| {
        ui.collapsing("项目与 AI 会话", |ui| {
            let mut p = state.lock().unwrap();
            let mut action = None;
            let mut open_chat = None;
            let devices = directory.read().unwrap().clone();
            if let Some((code, id)) = &p.target
                && !devices
                    .devices
                    .iter()
                    .any(|d| &d.device_code == code && &d.endpoint_id == id)
            {
                *p = Panel::default();
            }
            ui.add_enabled_ui(!p.busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let previous = p.target.clone();
                    let label = p
                        .target
                        .as_ref()
                        .map(|t| t.0.clone())
                        .unwrap_or_else(|| "本机".into());
                    egui::ComboBox::from_id_salt("project-device")
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut p.target, None, "本机");
                            for d in devices
                                .devices
                                .iter()
                                .filter(|d| d.endpoint_id != client.identity().endpoint_id)
                            {
                                ui.selectable_value(
                                    &mut p.target,
                                    Some((d.device_code.clone(), d.endpoint_id.clone())),
                                    format!("{} · {}", d.name, d.device_code),
                                );
                            }
                        });
                    if previous != p.target {
                        *p = Panel {
                            target: p.target.take(),
                            ..Default::default()
                        };
                    }
                    if ui.button("刷新").clicked() || !p.loaded {
                        action = Some(Action::Refresh);
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut p.path)
                            .hint_text("目标设备上的绝对目录路径"),
                    );
                    if ui
                        .add_enabled(!p.path.trim().is_empty(), egui::Button::new("打开项目"))
                        .clicked()
                    {
                        action = Some(Action::Open(p.path.clone()));
                    }
                });
                if let Some(error) = &p.error {
                    ui.label(error);
                }
                egui::ScrollArea::vertical()
                    .max_height(220.)
                    .show(ui, |ui| {
                        if p.loaded && p.projects.is_empty() && p.error.is_none() && !p.busy {
                            ui.label("暂无项目");
                        }
                        for project in &p.projects {
                            let selected = p.selected.as_ref() == Some(&project.id);
                            if ui
                                .selectable_label(
                                    selected,
                                    format!("{}   {}", project.name, project.path),
                                )
                                .clicked()
                            {
                                action = Some(Action::Select(project.id.clone()));
                            }
                            if selected {
                                ui.indent(&project.id, |ui| {
                                    if ui.button("新建 AI 会话").clicked() {
                                        action = Some(Action::Create(project.id.clone()));
                                    }
                                    for session in &p.sessions {
                                        if ui
                                            .selectable_label(
                                                p.chat.as_ref().is_some_and(|v| v.id == session.id),
                                                &session.title,
                                            )
                                            .on_hover_text(&session.id)
                                            .clicked()
                                        {
                                            open_chat =
                                                Some(chat::View::new(&project.id, &session.id));
                                        }
                                    }
                                });
                            }
                        }
                    });
            });
            if let Some(view) = open_chat {
                p.chat = Some(view);
            }
            let selected_target = p.target.clone();
            if let Some(view) = p.chat.as_mut() {
                view.show(ui, &runtime, &client, selected_target);
            }
            if p.busy {
                ui.spinner();
            }
            if let Some(action) = action {
                p.busy = true;
                p.loaded = true;
                p.error = None;
                let target = p.target.clone();
                let state = state.clone();
                let client = client.clone();
                let ctx = ui.ctx().clone();
                let creating = matches!(action, Action::Create(_));
                runtime.spawn(async move {
                    let result = run(client, target.clone(), action).await;
                    let mut p = state.lock().unwrap();
                    if p.target != target {
                        return;
                    }
                    p.busy = false;
                    match result {
                        Ok(Update::Projects(items)) => {
                            p.chat = None;
                            p.projects = items;
                            p.selected = None;
                            p.sessions.clear();
                        }
                        Ok(Update::Sessions(id, items)) => {
                            p.chat = if creating {
                                items.first().map(|s| chat::View::new(&id, &s.id))
                            } else {
                                None
                            };
                            p.selected = Some(id);
                            p.sessions = items;
                        }
                        Err(e) => p.error = Some(e.to_string()),
                    }
                    ctx.request_repaint();
                });
            }
        });
    })
}
