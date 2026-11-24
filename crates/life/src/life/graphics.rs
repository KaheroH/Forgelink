use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

// This module is meant to contain code for handling rendering graphics within a window
// I have previously attempted to learn windowing and shaders from tutorials -- not this time.
// I hate tutorials, I never finish them. I'm just going to go into flow and fuck around until it
// makes sense.
//
// `winit` is the library used most often for making windows in rust. It does not control drawing
// anything within the window, just spawning the window and providing handlers for events that take
// place within the window. Creating a window requires an EventLoop, which I would prefer to
// maintain outside of the main.rs. I have an app struct which I can construct using the builder
// pattern with a new() function, which recieves arguments to pass to the event/window created,
// and a start() function which returns the EventLoop and Window associated with the application? We
// can give it a try.
//
#[derive(Default)]
pub struct App {
    window: Option<Window>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.window = Some(
            event_loop
                .create_window(Window::default_attributes().with_title("Test Window"))
                .unwrap(),
        );
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                println!("Ight, that's it I guess.");
                event_loop.exit();
            }
            WindowEvent::RedrawRequested => {
                self.window.as_ref().unwrap().request_redraw();
            }
            _ => (),
        }
    }
}
