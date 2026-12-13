mod api;
mod app;
mod history;
mod ui;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    app::App::new().run()
}
