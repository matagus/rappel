//! The one window the app lives in.

use std::rc::Rc;

use gtk4 as gtk;
use libadwaita as adw;

use adw::prelude::*;

/// The window, and what it is showing.
pub struct Shell {
    /// The window. It is created here and never replaced.
    #[allow(dead_code)] // kept so the shell owns the window for its lifetime
    pub window: adw::ApplicationWindow,
}

impl Shell {
    /// Creates the window around `content` and presents it.
    pub fn new(app: &adw::Application, content: &impl IsA<gtk::Widget>) -> Rc<Self> {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Rappel")
            .default_width(1000)
            .default_height(700)
            .width_request(360)
            .height_request(294)
            .content(content)
            .build();
        window.present();
        Rc::new(Self { window })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::with_gtk;

    #[test]
    fn shell_wraps_content_in_the_apps_one_window() {
        with_gtk(|| {
            // Arrange: one application for this test.
            adw::init().expect("libadwaita init");
            let app = adw::Application::builder()
                .application_id("io.github.matagus.Rappel.shell-tests")
                .build();
            let content = gtk::Label::new(Some("content"));

            // Act
            let shell = Shell::new(&app, &content);

            // Assert: the window belongs to the app and shows the content.
            assert_eq!(shell.window.application().as_ref(), Some(app.upcast_ref()));
            assert_eq!(shell.window.title().as_deref(), Some("Rappel"));
            assert_eq!(
                shell.window.content().and_downcast::<gtk::Label>(),
                Some(content)
            );
            shell.window.close();
        });
    }
}
