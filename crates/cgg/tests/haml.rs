//! HAML views (`.haml`): read as Ruby, their helper calls linked to the
//! application's helper modules at `low`, unescaped output flagged.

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
fn views_call_helpers_and_flag_unescaped_output() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/helpers/people_helper.rb",
        "module PeopleHelper\n  def person_image_link(person, opts = {})\n    link_to(person.name, person)\n  end\n\n  def never_used\n  end\nend\n",
    );
    write(
        tmp.path(),
        "app/helpers/application_helper.rb",
        "module ApplicationHelper\n  def timeago(time)\n    time.to_s\n  end\nend\n",
    );
    // Not a helper module: lives outside helpers/.
    write(
        tmp.path(),
        "app/models/report.rb",
        "class Report\n  def summary\n  end\nend\n",
    );
    write(
        tmp.path(),
        "app/views/conversations/_show.haml",
        "-# A conversation\n\
         .conversation\n\
         \x20 - conversation.participants.each do |participant|\n\
         \x20   .avatar\n\
         \x20     = person_image_link(participant, size: :thumb_small)\n\
         \x20 .last-message\n\
         \x20   != t('.last', timeago: timeago(conversation.updated_at))\n\
         \x20 %p= summary\n",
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
    let view = c
        .values()
        .find(|v| v["qualified_name"] == "Haml__show::_render_template")
        .expect("the view's render method");
    assert_eq!(view["start_line"], 1);
    let attrs = view["attributes"].to_string();
    assert!(attrs.contains("unencoded-output:7"), "{attrs}");
    let edges: Vec<(String, String, u64, String, String, String)> = g["edges"]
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
                e["uncertain"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let call = |dst: &str| {
        edges
            .iter()
            .find(|(s, d, ..)| s == "Haml__show::_render_template" && d == dst)
            .cloned()
    };
    let p = call("PeopleHelper::person_image_link").expect("person_image_link");
    assert_eq!(
        (p.2, p.3.as_str(), p.4.as_str(), p.5.as_str()),
        (5, "low", "rails-view-helper", "name-only")
    );
    let t = call("ApplicationHelper::timeago").expect("timeago");
    assert_eq!(t.2, 7);
    // A model's method is not a helper the view sees.
    assert!(call("Report::summary").is_none(), "{edges:#?}");
    assert!(call("PeopleHelper::never_used").is_none());
}
