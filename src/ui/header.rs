//! Top application bar: sidebar toggle, identity, search, appearance, account menu.

use relm4::gtk::prelude::*;
use relm4::prelude::*;
use relm4::{adw, gtk};

use crate::app::APP_NAME;
use crate::config::Config;
use crate::models::account::{Account, AccountEntry};
use crate::ui::icon_button;
use crate::ui::icons::Icon;
use crate::ui::search_bar;
use relm4::gtk::{gdk, glib};

pub struct Header {
    account: Option<Account>,
    search: gtk::SearchEntry,
    /// Every account signed in on this computer, with its stored thumbnail.
    accounts: Vec<AccountEntry>,
    current: Option<String>,
}

/// Turns a stored PNG thumbnail into something `adw::Avatar` can show.
fn texture(png: &[u8]) -> Option<gdk::Texture> {
    gdk::Texture::from_bytes(&glib::Bytes::from(png)).ok()
}

pub struct HeaderInit {
    pub config: Config,
}

#[derive(Debug)]
pub enum HeaderInput {
    SetAccount(Option<Account>),
    /// The saved accounts (for the switcher) and which one is open.
    SetAccounts {
        current: Option<String>,
        accounts: Vec<AccountEntry>,
    },
    /// The `/` shortcut.
    FocusSearch,
}

#[derive(Debug)]
pub enum HeaderOutput {
    ToggleSidebar(bool),
    Search(String),
    OpenSettings,
    OpenShortcuts,
    Quit,
    SignOut,
    /// Open another saved account.
    SwitchAccount(String),
    /// Sign in with one more Google account.
    AddAccount,
}

pub struct HeaderWidgets {
    avatar: adw::Avatar,
    email: gtk::Label,
    others: gtk::Box,
    popover: gtk::Popover,
}

impl SimpleComponent for Header {
    type Init = HeaderInit;
    type Input = HeaderInput;
    type Output = HeaderOutput;
    type Root = adw::HeaderBar;
    type Widgets = HeaderWidgets;

    fn init_root() -> Self::Root {
        let bar = adw::HeaderBar::new();
        bar.add_css_class("gm-header");
        bar
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        // Start: sidebar toggle + app identity.
        let toggle = gtk::ToggleButton::builder()
            .active(init.config.sidebar_visible)
            .tooltip_text("Main menu")
            .build();
        toggle.set_child(Some(&Icon::Sidebar.image()));
        {
            let sender = sender.clone();
            toggle.connect_toggled(move |button| {
                let _ = sender.output(HeaderOutput::ToggleSidebar(button.is_active()));
            });
        }

        let brand = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        brand.add_css_class("gm-brand");
        // The full-colour application icon (envelope), not a recolourable glyph.
        let logo = gtk::Image::from_icon_name(crate::app::APP_ID);
        logo.set_pixel_size(30);
        logo.add_css_class("gm-brand-logo");
        let name = gtk::Label::new(Some(APP_NAME));
        name.add_css_class("gm-brand-title");
        brand.append(&logo);
        brand.append(&name);

        root.pack_start(&toggle);
        root.pack_start(&brand);

        // Centre: Gmail search.
        let (search, search_entry) = search_bar::build({
            let sender = sender.clone();
            move |query| {
                let _ = sender.output(HeaderOutput::Search(query));
            }
        });
        root.set_title_widget(Some(&search));

        // End (packed right-to-left): account menu, then settings.
        let avatar = adw::Avatar::new(36, None, true);
        let email = gtk::Label::new(None);
        email.add_css_class("heading");
        email.set_selectable(true);

        let sign_out = gtk::Button::new();
        let sign_out_content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        sign_out_content.append(&Icon::SignOut.image());
        sign_out_content.append(&gtk::Label::new(Some("Sign out")));
        sign_out.set_child(Some(&sign_out_content));
        sign_out.add_css_class("flat");

        let menu_item = |icon: Icon, text: &str| {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            content.append(&icon.image());
            content.append(&gtk::Label::new(Some(text)));
            let button = gtk::Button::new();
            button.set_child(Some(&content));
            button.add_css_class("flat");
            button
        };
        let shortcuts = menu_item(Icon::Info, "Keyboard shortcuts");
        let quit = menu_item(Icon::Close, "Quit");
        let add_account = menu_item(Icon::Add, "Add another account");

        // The other saved accounts, filled by `update_view`.
        let others = gtk::Box::new(gtk::Orientation::Vertical, 2);

        let menu = gtk::Box::new(gtk::Orientation::Vertical, 8);
        menu.set_margin_top(12);
        menu.set_margin_bottom(12);
        menu.set_margin_start(12);
        menu.set_margin_end(12);
        menu.append(&email);
        menu.append(&others);
        menu.append(&add_account);
        menu.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        menu.append(&shortcuts);
        menu.append(&sign_out);
        menu.append(&quit);

        let account_popover = gtk::Popover::new();
        account_popover.set_child(Some(&menu));
        {
            let popover = account_popover.clone();
            let sender = sender.clone();
            shortcuts.connect_clicked(move |_| {
                popover.popdown();
                let _ = sender.output(HeaderOutput::OpenShortcuts);
            });
        }
        {
            let popover = account_popover.clone();
            let sender = sender.clone();
            add_account.connect_clicked(move |_| {
                popover.popdown();
                let _ = sender.output(HeaderOutput::AddAccount);
            });
        }
        {
            let popover = account_popover.clone();
            let sender = sender.clone();
            quit.connect_clicked(move |_| {
                popover.popdown();
                let _ = sender.output(HeaderOutput::Quit);
            });
        }
        {
            let popover = account_popover.clone();
            let sender = sender.clone();
            sign_out.connect_clicked(move |_| {
                popover.popdown();
                let _ = sender.output(HeaderOutput::SignOut);
            });
        }

        let account_button = gtk::MenuButton::builder()
            .child(&avatar)
            .popover(&account_popover)
            .tooltip_text("Account")
            .build();
        account_button.add_css_class("flat");
        account_button.add_css_class("circular");
        root.pack_end(&account_button);

        let settings = icon_button(Icon::Settings, "Settings");
        {
            let sender = sender.clone();
            settings.connect_clicked(move |_| {
                let _ = sender.output(HeaderOutput::OpenSettings);
            });
        }
        root.pack_end(&settings);

        ComponentParts {
            model: Header {
                account: None,
                search: search_entry,
                accounts: Vec::new(),
                current: None,
            },
            widgets: HeaderWidgets {
                avatar,
                email,
                others,
                popover: account_popover,
            },
        }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            HeaderInput::SetAccount(account) => self.account = account,
            HeaderInput::SetAccounts { current, accounts } => {
                self.current = current;
                self.accounts = accounts;
            }
            HeaderInput::FocusSearch => {
                self.search.grab_focus();
            }
        }
    }

    fn update_view(&self, widgets: &mut Self::Widgets, sender: ComponentSender<Self>) {
        // The open account: the signed-in one, else the one being restored/previewed.
        let open = self
            .account
            .as_ref()
            .map(|a| a.email_address.clone())
            .or_else(|| self.current.clone());
        match &self.account {
            Some(account) => {
                widgets.avatar.set_text(Some(account.display_name.as_str()));
                widgets.email.set_label(&account.email_address);
            }
            None => {
                widgets.avatar.set_text(None);
                widgets.email.set_label(open.as_deref().unwrap_or(""));
            }
        }
        let photo = open.as_deref().and_then(|email| {
            self.accounts
                .iter()
                .find(|entry| entry.email.eq_ignore_ascii_case(email))
                .and_then(|entry| entry.avatar_png.as_deref())
                .and_then(texture)
        });
        widgets.avatar.set_custom_image(photo.as_ref());

        // One row per *other* saved account.
        while let Some(child) = widgets.others.first_child() {
            widgets.others.remove(&child);
        }
        for entry in self.accounts.iter().filter(|e| {
            open.as_deref()
                .map_or(true, |o| !o.eq_ignore_ascii_case(&e.email))
        }) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let small = adw::Avatar::new(28, Some(&entry.display_name), true);
            small.set_custom_image(entry.avatar_png.as_deref().and_then(texture).as_ref());
            let label = gtk::Label::new(Some(&entry.email));
            label.set_xalign(0.0);
            row.append(&small);
            row.append(&label);
            let button = gtk::Button::new();
            button.set_child(Some(&row));
            button.add_css_class("flat");
            let (sender, popover, email) =
                (sender.clone(), widgets.popover.clone(), entry.email.clone());
            button.connect_clicked(move |_| {
                popover.popdown();
                let _ = sender.output(HeaderOutput::SwitchAccount(email.clone()));
            });
            widgets.others.append(&button);
        }
        widgets
            .others
            .set_visible(widgets.others.first_child().is_some());
    }
}
