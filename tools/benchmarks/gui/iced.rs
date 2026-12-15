mod common;
use common::Probe;
use iced::advanced::{Layout, Widget, layout, mouse, renderer, widget::Tree};
use iced::widget::{space, stack};
use iced::{Element, Length, Rectangle, Renderer, Size, Subscription, Task, Theme, window};
use ruviz::core::{DisplayedFrameInfo, Plot};
use ruviz_iced::{Event, Message as PlotMessage, PlotState, UploadMode, plot};

// The marker is drawn on top of the plot in the same widget tree. A window
// event alone cannot establish which image has reached the draw stage.
struct Marker {
    probe: Probe,
    info: Option<DisplayedFrameInfo>,
}

impl Widget<Message, Theme, Renderer> for Marker {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _: &Tree,
        _: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        if let Some(info) = &self.info {
            self.probe.paint(info);
        }
    }
}

enum Message {
    Scale(f32),
    Plot(PlotMessage),
    Tick,
}

struct App {
    probe: Probe,
    source: Plot,
    state: Option<PlotState>,
}

impl App {
    fn update(&mut self, message: Message) -> Task<Message> {
        if self.probe.done() {
            return iced::exit();
        }
        match message {
            Message::Scale(scale) => {
                let mode = if std::env::var("RUVIZ_ICED_UPLOAD").as_deref() == Ok("redraw") {
                    UploadMode::OnRedraw
                } else {
                    UploadMode::Background
                };
                let mut state = PlotState::static_view(self.source.clone())
                    .upload_mode(mode)
                    .fixed_pixels(self.probe.width, self.probe.height)
                    .scale_factor(scale)
                    .prefer_gpu(false);
                let task = state.request_render().into_task().map(Message::Plot);
                self.state = Some(state);
                task
            }
            Message::Plot(message) => {
                let state = self.state.as_mut().expect("plot initialized");
                let update = state.update(message);
                if let Some(Event::Error(e)) = update.event() {
                    panic!("Iced plot failed: {e}");
                }
                update.into_task().map(Message::Plot)
            }
            Message::Tick => Task::none(),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let tick = if self.probe.continuous_redraws() {
            window::frames().map(|_| Message::Tick)
        } else {
            Subscription::none()
        };
        match &self.state {
            Some(state) => Subscription::batch([tick, state.subscription().map(Message::Plot)]),
            None => tick,
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let Some(state) = &self.state else {
            return space().into();
        };
        let widget: Element<'_, PlotMessage> = plot(state).into();
        let widget = widget.map(Message::Plot);
        stack![
            widget,
            Element::new(Marker {
                probe: self.probe.clone(),
                info: state.displayed_frame_info(),
            })
        ]
        .into()
    }
}

fn main() -> iced::Result {
    let Some((probe, source)) = Probe::setup() else {
        return Ok(());
    };
    let size = Size::new(probe.width, probe.height);
    iced::application(
        move || {
            let initial = window::oldest()
                .and_then(window::scale_factor)
                .map(Message::Scale);
            (
                App {
                    probe: probe.clone(),
                    source: source.clone(),
                    state: None,
                },
                initial,
            )
        },
        App::update,
        App::view,
    )
    .title("ruviz | Iced frame timing")
    .window(window::Settings {
        size,
        resizable: false,
        ..Default::default()
    })
    .settings(iced::Settings {
        vsync: std::env::var_os("RUVIZ_FRAME_NO_VSYNC").is_none(),
        ..Default::default()
    })
    .subscription(App::subscription)
    .run()
}
