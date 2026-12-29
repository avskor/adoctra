use super::Event;
use iced::advanced::{
    Layout, Widget, layout, renderer,
    widget::{Operation, Tree, tree},
};
use iced::widget::{container, stack};
use iced::{Color, Element, Length, Rectangle, Renderer, Size, Theme, mouse};

pub(super) fn view<'a>(
    workspace: Element<'a, Event>,
    prompt: Option<Element<'a, Event>>,
) -> Element<'a, Event> {
    // Keep the workspace in the same stack slot even when the prompt closes.
    let Some(prompt) = prompt else {
        return stack![workspace].into();
    };
    stack![
        Element::new(Background(workspace)),
        container(prompt)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::background(Color::BLACK.scale_alpha(0.35))),
    ]
    .into()
}

// Reuse the workspace tree, but leave update, mouse interaction and overlays
// disabled so editor shortcuts, scrolling and popups cannot reach the prompt.
struct Background<'a>(Element<'a, Event>);

impl Widget<Event, Theme, Renderer> for Background<'_> {
    fn tag(&self) -> tree::Tag {
        self.0.as_widget().tag()
    }
    fn state(&self) -> tree::State {
        self.0.as_widget().state()
    }
    fn children(&self) -> Vec<Tree> {
        self.0.as_widget().children()
    }
    fn diff(&self, tree: &mut Tree) {
        self.0.as_widget().diff(tree);
    }
    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.0.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.0
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.0.as_widget().draw(
            tree,
            renderer,
            theme,
            style,
            layout,
            mouse::Cursor::Unavailable,
            viewport,
        );
    }
}
