//! The service provider a store registers to install the package.

use std::sync::Once;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use rusty_register::config::bagisto::Bagisto;
use rusty_register::support::theme::{RenderTemplate, listen_render};

use crate::{http, method, migrations};

/// Adds the `przelewy24` method's routes, views, tables, refund listener and commands. The
/// method is offered only once `P24_ENABLED` is set and its credentials are complete.
pub struct Przelewy24ServiceProvider;

impl ServiceProvider for Przelewy24ServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());
        crate::gateway::register(app);

        let admin_url = app.config().section::<Bagisto>().admin_url.clone();
        app.routing()
            .web(move |route| http::routes(route, &admin_url))
            .assets("przelewy24", laravel::embed!("public"));
        app.views().namespace("przelewy24", laravel::embed!("resources/views"));

        app.schedule().command("przelewy24:refunds").every_fifteen_minutes();
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        static CHECKOUT_NOTE: Once = Once::new();

        CHECKOUT_NOTE.call_once(|| {
            listen_render("bagisto.shop.checkout.onepage.payment-method.description.after", |_| {
                vec![RenderTemplate::Html(format!(
                    "<p v-if=\"payment.method === '{}'\" class=\"mt-1 text-xs text-zinc-500\">\
                     Po złożeniu zamówienia przejdziesz na stronę płatności Przelewy24.</p>",
                    method::CODE
                ))]
            });
        });

        Ok(())
    }
}
