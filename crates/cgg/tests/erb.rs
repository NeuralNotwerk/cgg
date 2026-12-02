//! ERB templates (`.erb`): read as Ruby, their helper calls linked to the
//! application's helper modules at `low`, partials they render by name
//! linked to the partial's view, unescaped output flagged.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

#[test]
fn views_call_helpers_render_partials_and_flag_unescaped_output() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/helpers/stories_helper.rb",
        "module StoriesHelper\n  def story_link(story)\n    link_to(story.title, story)\n  end\nend\n",
    );
    write(
        tmp.path(),
        "app/views/stories/show.html.erb",
        "<h1><%= story_link(@story) %></h1>\n\
         <% @story.comments.each do |c| %>\n\
         \x20 <%= render partial: 'comment', locals: { c: c } %>\n\
         <% end %>\n\
         <%== @story.body %>\n\
         <%= render 'shared/nav' %>\n\
         <%= render \"missing\" %>\n",
    );
    write(
        tmp.path(),
        "app/views/stories/_comment.html.erb",
        "<p><%= c.text %></p>\n",
    );
    // A HAML partial rendered from ERB.
    write(
        tmp.path(),
        "app/views/shared/_nav.html.haml",
        "%nav= story_link(nil)\n",
    );

    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let show = "Erb_show_html::_render_template";
    let view = c
        .values()
        .find(|v| v["qualified_name"] == show)
        .expect("the view's body");
    assert_eq!(view["start_line"], 1);
    let attrs = view["attributes"].to_string();
    assert!(attrs.contains("unencoded-output:5"), "{attrs}");
    let edges: Vec<(String, String, u64, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["site_line"].as_u64().unwrap_or(0),
                e["confidence"].as_str().unwrap_or("").to_string(),
                e["resolver"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let call = |src: &str, dst: &str| {
        edges
            .iter()
            .find(|(s, d, ..)| s == src && d == dst)
            .cloned()
    };
    let h = call(show, "StoriesHelper::story_link").expect("helper");
    assert_eq!(
        (h.2, h.3.as_str(), h.4.as_str()),
        (1, "low", "rails-view-helper")
    );
    let p = call(show, "Erb__comment_html::_render_template").expect("partial");
    assert_eq!(
        (p.2, p.3.as_str(), p.4.as_str()),
        (3, "low", "rails-partial")
    );
    let n = call(show, "Haml__nav_html::_render_template").expect("haml partial");
    assert_eq!(n.2, 6);
    assert!(
        call(
            "Haml__nav_html::_render_template",
            "StoriesHelper::story_link"
        )
        .is_some(),
        "{edges:#?}"
    );
    // `render` never binds a view to itself.
    assert!(!edges.iter().any(|(s, d, ..)| s == d), "{edges:#?}");
}
