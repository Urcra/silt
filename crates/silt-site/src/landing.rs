//! The landing page, the site's root (ADR 0033): `docs/landing.md`'s words,
//! laid out section by section, with the figures its sections are drawn with
//! and the app itself to try, on a daemon that runs in the page (`web/demo/`).

use crate::{COPY_BUTTON, FONTS, LANDING, MARK, NOUS, REPOSITORY, Rendered, SCRIPT, STYLE, escape, render, slug};

/// The page's own rules, beside the ones the docs share.
const PAGE_STYLE: &str = include_str!("landing/landing.css");
/// Points the demo at the part of it a visitor picked, and tells it the page's theme.
const PAGE_SCRIPT: &str = include_str!("landing/landing.js");
/// Follows what an agent does across the sandbox's figure.
const SANDBOX_SCRIPT: &str = include_str!("landing/sandbox.js");
/// The layers under the hero.
const STRATA: &str = include_str!("landing/strata.svg");

/// How a section is laid out when it doesn't run across the page.
enum Look {
    /// Its words beside a figure.
    Beside(&'static str),
    /// Its words, and a figure under them as wide as the page.
    Over(&'static str),
    /// Half the page, beside the half before or after it.
    Half,
}

/// The sections that don't run across the page, by their heading's anchor.
const LOOKS: &[(&str, Look)] = &[
    ("how-the-sandbox-works", Look::Over(include_str!("landing/sandbox.html"))),
    ("no-telemetry-now-or-later", Look::Beside(include_str!("landing/network.html"))),
    ("run-your-own-server-or-none", Look::Half),
    ("stay-in-the-terminal-if-you-like", Look::Half),
    ("where-the-sandbox-stops", Look::Half),
    ("where-silt-is-today", Look::Half),
];

/// The parts of the demo the page offers, by the names `web/demo/main.tsx` knows them by.
const TOUR: &[(&str, &str)] = &[
    ("work", "Watch an agent work"),
    ("sandbox", "Approve what leaves the sandbox"),
    ("auto", "Overrule Auto’s refusal"),
    ("offline", "Go offline"),
    ("rules", "Set a workspace’s rules"),
    ("usage", "Compare what agents cost"),
];

/// The nightly's desktop builds, by platform, as `release.yml` names them.
const DOWNLOADS: &[(&str, &[(&str, &str)])] = &[
    (
        "Linux",
        &[
            ("AppImage", "x86_64-unknown-linux-gnu.AppImage"),
            ("deb", "x86_64-unknown-linux-gnu.deb"),
            ("rpm", "x86_64-unknown-linux-gnu.rpm"),
        ],
    ),
    ("macOS", &[("Apple silicon", "aarch64-apple-darwin.dmg"), ("Intel", "x86_64-apple-darwin.dmg")]),
    ("Windows", &[("Installer", "x86_64-pc-windows-msvc-setup.exe"), ("MSI", "x86_64-pc-windows-msvc.msi")]),
];

/// `landing.md` in the parts the page lays out: the hero (its title, first
/// paragraph and links), and each `##` section.
pub struct Landing {
    hero: Rendered,
    sections: Vec<Rendered>,
}

impl Landing {
    pub fn read(markdown: &str) -> Landing {
        let mut chunks = markdown.split("\n## ");
        let hero = render(LANDING, chunks.next().unwrap_or(""));
        let sections = chunks.map(|chunk| render(LANDING, &format!("# {chunk}"))).collect();
        Landing { hero, sections }
    }

    pub fn links(&self) -> Vec<String> {
        self.sections.iter().chain([&self.hero]).flat_map(|part| part.links.iter().cloned()).collect()
    }

    /// A section `LOOKS` names that the page doesn't have, as after its heading changed.
    pub fn figure_without_a_section(&self) -> Option<&'static str> {
        LOOKS.iter().map(|(of, _)| *of).find(|of| !self.sections.iter().any(|section| slug(&section.title) == *of))
    }

    /// The page, framing the demo when the site has it.
    pub fn document(&self, demo: bool) -> String {
        let try_it = if demo { "<a href=\"#try\">Try it</a>" } else { "" };
        format!(
            "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
             <title>Silt · {title}</title><meta name=\"description\" content=\"{description}\">\
             <meta property=\"og:type\" content=\"website\"><meta property=\"og:site_name\" content=\"Silt\">\
             <meta property=\"og:title\" content=\"{title}\"><meta property=\"og:description\" content=\"{description}\">\
             <link rel=\"icon\" href=\"{ICON}\">\n{FONTS}<style>{NOUS}{STYLE}{PAGE_STYLE}</style></head>\n\
             <body class=\"landing\"><header class=\"topbar\"><div class=\"bar wrap\"><a class=\"brand\" href=\"index.html\">{MARK}silt</a>\
             <nav aria-label=\"site\"><span>{try_it}<a href=\"#how-the-sandbox-works\">Sandbox</a><a href=\"#no-telemetry-now-or-later\">Privacy</a><a href=\"self-hosting.html\">Self-hosting</a></span>\
             <a href=\"guide/index.html\">Docs</a></nav><span class=\"right\"><a href=\"{REPOSITORY}\">GitHub</a>\
             <a class=\"button\" href=\"#get\">Download</a></span></div></header>\n\
             <main><section class=\"hero\"><div class=\"wrap words\">{hero}<p class=\"facts\">Open source under AGPL-3.0. Linux, macOS and Windows, in alpha.</p></div>\
             {demo}{STRATA}</section>\n<div id=\"features\">{sections}</div>\n{get}</main>\n\
             <footer><div class=\"wrap\"><a class=\"brand\" href=\"index.html\">{MARK}silt</a>\
             <nav aria-label=\"footer\"><a href=\"guide/index.html\">Guide</a><a href=\"self-hosting.html\">Self-hosting</a>\
             <a href=\"reference/cli.html\">CLI reference</a><a href=\"changelog.html\">Changelog</a><a href=\"architecture.html\">How it’s built</a>\
             <a href=\"{REPOSITORY}\">GitHub</a></nav></div></footer>{SCRIPT}<script>{PAGE_SCRIPT}{SANDBOX_SCRIPT}</script></body></html>\n",
            title = escape(&self.hero.title),
            description = escape(DESCRIPTION),
            hero = self.hero.body,
            demo = if demo { try_it_section() } else { String::new() },
            sections = self.laid_out(),
            get = get_section(),
        )
    }

    fn laid_out(&self) -> String {
        let mut html = String::new();
        let mut half_open = false;
        for section in &self.sections {
            let id = slug(&section.title);
            let body = section.body.replacen("<h1>", "<h2>", 1).replacen("</h1>", "</h2>", 1);
            match LOOKS.iter().find(|(of, _)| *of == id).map(|(_, look)| look) {
                Some(Look::Half) if half_open => {
                    html.push_str(&format!("<div id=\"{id}\">{body}</div></div></section>\n"));
                    half_open = false;
                }
                Some(Look::Half) => {
                    html.push_str(&format!("<section class=\"band halves\"><div class=\"wrap\"><div id=\"{id}\">{body}</div>"));
                    half_open = true;
                }
                Some(Look::Beside(figure)) => html.push_str(&format!(
                    "<section id=\"{id}\" class=\"band beside\"><div class=\"wrap\"><div class=\"words\">{body}</div>{figure}</div></section>\n"
                )),
                Some(Look::Over(figure)) => html.push_str(&format!(
                    "<section id=\"{id}\" class=\"band over\"><div class=\"wrap\">{body}{figure}</div></section>\n"
                )),
                None => {
                    html.push_str(&format!("<section id=\"{id}\" class=\"band wide\"><div class=\"wrap\">{body}</div></section>\n"));
                }
            }
        }
        if half_open {
            html.push_str("</div></section>\n");
        }
        html
    }
}

/// The app's own icon, in the page as the site ships no images.
const ICON: &str = "data:image/svg+xml,%3Csvg%20xmlns=%27http://www.w3.org/2000/svg%27%20viewBox=%270%200%20512%20512%27%3E%20%20%3Crect%20width=%27512%27%20height=%27512%27%20rx=%2796%27%20fill=%27%231f2a37%27/%3E%20%20%3Cpath%20d=%27M96%20176c64-48%20128%2048%20192%200s96-32%20128%200%27%20fill=%27none%27%20stroke=%27%237dd3c0%27%20stroke-width=%2740%27%20stroke-linecap=%27round%27/%3E%20%20%3Cpath%20d=%27M96%20272c64-48%20128%2048%20192%200s96-32%20128%200%27%20fill=%27none%27%20stroke=%27%23a7e3d6%27%20stroke-width=%2740%27%20stroke-linecap=%27round%27/%3E%20%20%3Cpath%20d=%27M96%20368c64-48%20128%2048%20192%200s96-32%20128%200%27%20fill=%27none%27%20stroke=%27%23d6f2eb%27%20stroke-width=%2740%27%20stroke-linecap=%27round%27/%3E%3C/svg%3E";

const DESCRIPTION: &str = "Silt is an open-source desktop app that runs Claude Code, Codex and other coding agents in a sandbox \
    without your credentials. No telemetry, no Silt service, and servers only if you run them.";

fn try_it_section() -> String {
    let tour: String = TOUR
        .iter()
        .enumerate()
        .map(|(at, (go, label))| {
            format!("<button type=\"button\" data-go=\"{go}\" aria-pressed=\"{}\">{label}</button>", at == 0)
        })
        .collect();
    format!(
        "<div id=\"try\" class=\"wrap try\"><a class=\"skip\" href=\"#features\">Skip the demo</a><div class=\"tour\" role=\"group\" aria-label=\"What to try\">{tour}</div>\
         <div class=\"window\"><iframe src=\"demo/index.html\" title=\"Silt, running in this page\" loading=\"lazy\"></iframe></div>\
         <p class=\"note\">This is the app itself. The work on silt in it is real commits, with conversations written around them. No model runs, and nothing you type leaves this page. \
         <a href=\"demo/index.html\" target=\"_blank\" rel=\"noopener\">Open it full size</a></p></div>"
    )
}

fn get_section() -> String {
    let platforms: String = DOWNLOADS
        .iter()
        .map(|(platform, files)| {
            let links: String = files
                .iter()
                .map(|(label, file)| {
                    format!("<a href=\"{REPOSITORY}/releases/download/nightly/silt-desktop-{file}\" aria-label=\"{platform}, {label}\">{label}</a>")
                })
                .collect();
            format!("<li><h3>{platform}</h3><p>{links}</p></li>")
        })
        .collect();
    format!(
        "<section id=\"get\" class=\"get\"><div class=\"wrap\"><div><h2>Get the nightly</h2>\
         <p>The desktop app carries the <code>silt</code> command inside it. The first time, it finds the folders your agents already worked in and offers to import those sessions.</p></div>\
         <ul>{platforms}</ul>\
         <div class=\"codeblock\"><div class=\"codebar\"><span>or build it with Cargo</span>{COPY_BUTTON}</div>\
         <pre><code>cargo install --locked --git {REPOSITORY} silt-cli</code></pre></div>\
         <p class=\"after\"><a href=\"guide/install.html\">What building it needs, and how updates work</a></p></div></section>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Landing {
        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
        Landing::read(&std::fs::read_to_string(docs.join(LANDING)).expect("read"))
    }

    #[test]
    fn every_look_has_its_section() {
        assert_eq!(page().figure_without_a_section(), None);
        assert!(Landing::read("# Silt\n").figure_without_a_section().is_some());
    }

    #[test]
    fn the_demo_is_framed_only_when_the_site_has_it() {
        assert!(page().document(true).contains("<iframe src=\"demo/index.html\""));
        let without = page().document(false);
        assert!(!without.contains("<iframe") && !without.contains("#try\""), "{without}");
    }

    #[test]
    fn each_section_of_the_markdown_is_on_the_page_once() {
        let page = page();
        let html = page.document(false);
        for section in &page.sections {
            assert_eq!(html.matches(&format!("id=\"{}\"", slug(&section.title))).count(), 1, "{}", section.title);
        }
        assert_eq!(html.matches("<section").count(), html.matches("</section>").count());
        assert_eq!(html.matches("<div").count(), html.matches("</div>").count());
    }

    #[test]
    fn the_demo_knows_each_part_the_page_offers() {
        let main = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/demo/main.tsx");
        let main = std::fs::read_to_string(main).expect("read");
        for (go, _) in TOUR {
            assert!(main.contains(&format!("  {go}: ")), "web/demo/main.tsx has no `{go}`");
        }
    }
}
