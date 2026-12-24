//! Full-resolution images are read on demand, never as part of the chat snapshot.
use super::*;
use iced::{widget::image::Handle, window};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum Target {
    Draft(ChatId, usize),
    Sent(MessageId, usize),
}

#[derive(Clone)]
pub enum Input {
    Open(Target),
    Windowed(Uuid, window::Id),
    Loaded(Uuid, Result<Option<Picture>, ()>),
    Close,
}

#[derive(Clone)]
pub struct Picture {
    pub handle: Handle,
    pub width: u32,
    pub height: u32,
}

pub enum Display {
    Loading,
    Full(Picture),
    Preview(&'static str),
}

pub struct Viewer {
    key: Uuid,
    restore: Option<window::Id>,
    pub card: attachments::Card,
    pub display: Display,
}

enum Source {
    Draft(Arc<[u8]>),
    Sent(MeshOrchestrator, MessageId, u32),
}

impl Source {
    async fn read(self) -> AppResult<Option<Picture>> {
        match self {
            Self::Draft(bytes) => decode(bytes).await.map(Some),
            Self::Sent(engine, id, index) => match engine.attachment_image(id, index).await? {
                Some(bytes) => decode(bytes).await.map(Some),
                None => Ok(None),
            },
        }
    }
}

async fn decode(bytes: impl AsRef<[u8]> + Send + 'static) -> AppResult<Picture> {
    tokio::task::spawn_blocking(move || {
        let bytes = bytes.as_ref();
        let format = image::guess_format(bytes)
            .map_err(|_| AppError::Attachment("Invalid image format."))?;
        let decoded = attachments::decode(bytes, format)?.into_rgba8();
        let (width, height) = decoded.dimensions();
        Ok(Picture {
            width,
            height,
            handle: Handle::from_rgba(width, height, decoded.into_raw()),
        })
    })
    .await
    .map_err(|_| AppError::Attachment("Could not decode image."))?
}

pub fn subscription() -> Subscription<Msg> {
    iced::event::listen_with(|event, _, _| match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            ..
        }) => Some(Msg::Viewer(Input::Close)),
        _ => None,
    })
}

impl App {
    fn picture_source(&self, target: Target) -> Option<(attachments::Card, Source)> {
        let (card, source) = match target {
            Target::Sent(id, index) => {
                let card = self.feed.data.attachments.get(&id)?.get(index)?;
                (
                    card,
                    Source::Sent(self.engine.clone()?, id, u32::try_from(index).ok()?),
                )
            }
            Target::Draft(id, index) => {
                let draft = self.attachments.drafts.get(&id)?;
                let bytes = draft.files.get(index)?.body.image()?;
                (draft.cards.get(index)?, Source::Draft(Arc::clone(bytes)))
            }
        };
        card.image.as_ref()?;
        Some((card.clone(), source))
    }

    pub fn viewer_update(&mut self, input: Input) -> Task<Msg> {
        match input {
            Input::Open(target) => {
                if self.viewer.is_some()
                    || self.form.is_some()
                    || self.picker.is_some()
                    || self.tab != Tab::Chats
                {
                    return Task::none();
                }
                let Some((card, source)) = self.picture_source(target) else {
                    return Task::none();
                };
                let key = Uuid::now_v7();
                self.viewer = Some(Viewer {
                    key,
                    restore: None,
                    card,
                    display: Display::Loading,
                });
                let window = window::get_oldest().then(move |id| match id {
                    Some(id) => window::get_mode(id).then(move |mode| {
                        if mode == window::Mode::Windowed {
                            Task::done(Msg::Viewer(Input::Windowed(key, id)))
                        } else {
                            Task::none()
                        }
                    }),
                    None => Task::none(),
                });
                let load = Task::perform(source.read(), move |result| {
                    Msg::Viewer(Input::Loaded(key, result.map_err(|_| ())))
                });
                return Task::batch([load, window]);
            }
            // Ignore delayed window and decoder responses after closing or reopening.
            Input::Windowed(key, id) => {
                if let Some(viewer) = self.viewer.as_mut().filter(|v| v.key == key) {
                    viewer.restore = Some(id);
                    return window::change_mode(id, window::Mode::Fullscreen);
                }
            }
            Input::Loaded(key, result) => {
                if let Some(viewer) = self.viewer.as_mut().filter(|v| v.key == key) {
                    viewer.display = match result {
                        Ok(Some(image)) => Display::Full(image),
                        Ok(None) => Display::Preview("Preview only · original was not saved"),
                        Err(()) => Display::Preview("Preview only · cannot load original"),
                    };
                }
            }
            Input::Close => {
                if let Some(id) = self.viewer.take().and_then(|v| v.restore) {
                    return window::change_mode(id, window::Mode::Windowed);
                }
            }
        }
        Task::none()
    }
}
