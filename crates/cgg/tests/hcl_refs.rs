//! HCL references: variables, locals, resources, data, modules, providers,
//! and the other dialects. Each row is a small tree with every edge its
//! graph must have, and no other.

use assert_cmd::Command;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use tempfile::TempDir;

/// `(name, files, edges)`.
type Row = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

const ROWS: &[Row] = &[
    (
        "var",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "t_x" "r" { q = var.a }"#,
        )],
        &["m.tf:resource::t_x::r -> m.tf:variable::a"],
    ),
    (
        "var_otherfile",
        &[
            (
                "v.tf",
                r#"variable "a" {}
"#,
            ),
            ("m.tf", r#"resource "t_x" "r" { q = var.a }"#),
        ],
        &["m.tf:resource::t_x::r -> v.tf:variable::a"],
    ),
    (
        "two_roots",
        &[
            (
                "p/v.tf",
                r#"variable "a" {}
"#,
            ),
            (
                "q/v.tf",
                r#"variable "a" {}
"#,
            ),
            ("p/m.tf", r#"output "o" { value = var.a }"#),
            ("q/m.tf", r#"output "o" { value = var.a }"#),
        ],
        &[
            "p/m.tf:output::o -> p/v.tf:variable::a",
            "q/m.tf:output::o -> q/v.tf:variable::a",
        ],
    ),
    (
        "not_parent",
        &[
            (
                "v.tf",
                r#"variable "a" {}
"#,
            ),
            ("q/m.tf", r#"output "o" { value = var.a }"#),
        ],
        &[],
    ),
    (
        "local",
        &[(
            "m.tf",
            r#"variable "a" {}
locals {
 l = var.a
 k = local.l
}
output "o" { value = local.k }"#,
        )],
        &[
            "m.tf:local::k -> m.tf:local::l",
            "m.tf:local::l -> m.tf:variable::a",
            "m.tf:output::o -> m.tf:local::k",
        ],
    ),
    (
        "resource",
        &[(
            "m.tf",
            r#"resource "t_x" "r" {}
output "o" { value = t_x.r.id }"#,
        )],
        &["m.tf:output::o -> m.tf:resource::t_x::r"],
    ),
    (
        "data",
        &[(
            "m.tf",
            r#"data "t_x" "r" {}
resource "t_x" "r" {}
output "o" { value = data.t_x.r.id }"#,
        )],
        &["m.tf:output::o -> m.tf:data::t_x::r"],
    ),
    (
        "ephemeral",
        &[(
            "m.tf",
            r#"ephemeral "t_x" "r" {}
output "o" { value = ephemeral.t_x.r.id }"#,
        )],
        &["m.tf:output::o -> m.tf:ephemeral::t_x::r"],
    ),
    (
        "module",
        &[
            (
                "m.tf",
                r#"module "v" {
 source = "./mod"
 a = 1
 count = 2
}
output "o" { value = module.v[0].out }"#,
            ),
            (
                "mod/x.tf",
                r#"variable "a" {}
variable "count" {}
output "out" { value = var.a }"#,
            ),
        ],
        &[
            "m.tf:module::v -> mod/x.tf:variable::a",
            "m.tf:output::o -> m.tf:module::v",
            "m.tf:output::o -> mod/x.tf:output::out",
            "mod/x.tf:output::out -> mod/x.tf:variable::a",
        ],
    ),
    (
        "module_up",
        &[
            (
                "mod/x.tf",
                r#"variable "a" {}
"#,
            ),
            (
                "ex/one/m.tf",
                r#"module "v" {
 source = "../../mod"
 a = 1 }"#,
            ),
        ],
        &["ex/one/m.tf:module::v -> mod/x.tf:variable::a"],
    ),
    (
        "module_registry",
        &[(
            "m.tf",
            r#"variable "a" {}
module "v" {
 source = "terraform-aws-modules/vpc/aws"
 a = 1 }
output "o" { value = module.v.out }
output "out" {}"#,
        )],
        &["m.tf:output::o -> m.tf:module::v"],
    ),
    (
        "module_splat",
        &[
            (
                "m.tf",
                r#"module "v" {
 source = "./mod" }
output "o" { value = module.v[*].out }
output "p" { value = module.v["a.]b"].out }"#,
            ),
            ("mod/x.tf", r#"output "out" {}"#),
        ],
        &[
            "m.tf:output::o -> m.tf:module::v",
            "m.tf:output::o -> mod/x.tf:output::out",
            "m.tf:output::p -> m.tf:module::v",
            "m.tf:output::p -> mod/x.tf:output::out",
        ],
    ),
    (
        "foreach",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "t_x" "r" {
 for_each = var.a
 n = each.value.name
}
resource "t_x" "s" {
 count = length(var.a)
 n = count.index
}
resource "each" "value" {}
resource "count" "index" {}"#,
        )],
        &[
            "m.tf:resource::t_x::r -> m.tf:variable::a",
            "m.tf:resource::t_x::s -> m.tf:variable::a",
        ],
    ),
    (
        "dynamic",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "ingress" "value" {}
resource "t_x" "r" {
 dynamic "ingress" {
 for_each = var.a
 content { p = ingress.value }
 }
}"#,
        )],
        &["m.tf:resource::t_x::r -> m.tf:variable::a"],
    ),
    (
        "dynamic_iter",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "it" "value" {}
resource "ingress" "value" {}
resource "t_x" "r" {
 dynamic "ingress" {
 for_each = var.a
 iterator = it
 content { p = it.value
 q = ingress.value.id }
 }
}"#,
        )],
        &[
            "m.tf:resource::t_x::r -> m.tf:resource::ingress::value",
            "m.tf:resource::t_x::r -> m.tf:variable::a",
        ],
    ),
    (
        "depends",
        &[(
            "m.tf",
            r#"resource "t_x" "r" {}
module "v" { source = "x/y/z" }
resource "t_x" "s" { depends_on = [t_x.r, module.v] }"#,
        )],
        &[
            "m.tf:resource::t_x::s -> m.tf:module::v",
            "m.tf:resource::t_x::s -> m.tf:resource::t_x::r",
        ],
    ),
    (
        "depends_old",
        &[(
            "m.tf",
            r#"resource "t_x" "r" {}
resource "t_x" "s" { depends_on = ["t_x.r"] }"#,
        )],
        &["m.tf:resource::t_x::s -> m.tf:resource::t_x::r"],
    ),
    (
        "alias",
        &[(
            "m.tf",
            r#"provider "aws" {}
provider "aws" { alias = "west" }
resource "t_x" "r" { provider = aws.west }
resource "t_x" "s" { provider = aws }
resource "aws" "west" {}
resource "t_x" "u" {}"#,
        )],
        &[
            "m.tf:resource::t_x::r -> m.tf:provider::aws@2",
            "m.tf:resource::t_x::s -> m.tf:provider::aws@1",
        ],
    ),
    (
        "alias_old",
        &[(
            "m.tf",
            r#"provider "aws" { alias = "west" }
resource "t_x" "r" { provider = "aws.west" }"#,
        )],
        &["m.tf:resource::t_x::r -> m.tf:provider::aws"],
    ),
    (
        "providers",
        &[
            (
                "m.tf",
                r#"provider "aws" {}
provider "aws" { alias = "west" }
module "v" {
 source = "./mod"
 providers = { aws.src = aws.west, aws = aws }
}"#,
            ),
            ("mod/x.tf", ""),
        ],
        &[
            "m.tf:module::v -> m.tf:provider::aws@1",
            "m.tf:module::v -> m.tf:provider::aws@2",
        ],
    ),
    (
        "moved",
        &[(
            "m.tf",
            r#"resource "t_x" "b" {}
moved {
 from = t_x.a
 to = t_x.b
}
removed { from = t_x.b }"#,
        )],
        &[],
    ),
    (
        "import",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "t_x" "b" {}
import {
 to = t_x.b
 id = var.a
}"#,
        )],
        &[],
    ),
    (
        "template",
        &[(
            "m.tf",
            r#"variable "a" {}
variable "b" {}
variable "c" {}
resource "t_x" "r" { n = "x-${var.a}-%{ if var.b }y%{ endif }-${upper("${var.c}")}" }"#,
        )],
        &[
            "m.tf:resource::t_x::r -> m.tf:variable::a",
            "m.tf:resource::t_x::r -> m.tf:variable::b",
            "m.tf:resource::t_x::r -> m.tf:variable::c",
        ],
    ),
    (
        "heredoc",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "t_x" "r" { n = <<-EOT
  hi ${var.a}
  not var.zz
  EOT
}"#,
        )],
        &["m.tf:resource::t_x::r -> m.tf:variable::a"],
    ),
    (
        "template_for",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "x" "id" {}
resource "t_x" "r" { n = "%{ for x in var.a ~}${x.id}%{ endfor ~}" }"#,
        )],
        &["m.tf:resource::t_x::r -> m.tf:variable::a"],
    ),
    (
        "escaped",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "t_x" "r" { n = "$${var.a} and var.a" }"#,
        )],
        &[],
    ),
    (
        "for",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "x" "id" {}
output "o" { value = [for x in var.a : x.id if x.id != ""] }
output "p" { value = { for k, x in var.a : k => x.id... } }"#,
        )],
        &[
            "m.tf:output::o -> m.tf:variable::a",
            "m.tf:output::p -> m.tf:variable::a",
        ],
    ),
    (
        "for_after",
        &[(
            "m.tf",
            r#"resource "x" "id" {}
output "o" { value = concat([for x in [] : x.id], [x.id.z]) }"#,
        )],
        &["m.tf:output::o -> m.tf:resource::x::id"],
    ),
    (
        "ops",
        &[(
            "m.tf",
            r#"variable "a" {}
variable "b" {}
resource "t_x" "r" {}
output "o" { value = !var.a && var.b == t_x.r.id ? -var.a : 1 }"#,
        )],
        &[
            "m.tf:output::o -> m.tf:resource::t_x::r",
            "m.tf:output::o -> m.tf:variable::a",
            "m.tf:output::o -> m.tf:variable::b",
        ],
    ),
    (
        "fn_label",
        &[(
            "m.tf",
            r#"resource "t_x" "upper" {}
locals { upper = 1 }
output "o" { value = upper("a") }"#,
        )],
        &[],
    ),
    (
        "fn_arg",
        &[(
            "m.tf",
            r#"variable "a" {}
output "o" { value = merge(var.a, { name = "x" }, jsonencode({ a = var.a })) }"#,
        )],
        &["m.tf:output::o -> m.tf:variable::a"],
    ),
    (
        "objkey",
        &[(
            "m.tf",
            r#"variable "a" {}
variable "k" {}
output "o" { value = { (var.a) = 1, k = 2, "${var.k}" = 3 } }"#,
        )],
        &[
            "m.tf:output::o -> m.tf:variable::a",
            "m.tf:output::o -> m.tf:variable::k",
        ],
    ),
    (
        "index_ref",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "t_x" "r" {}
output "o" { value = t_x.r[var.a].id }"#,
        )],
        &[
            "m.tf:output::o -> m.tf:resource::t_x::r",
            "m.tf:output::o -> m.tf:variable::a",
        ],
    ),
    (
        "splat_old",
        &[(
            "m.tf",
            r#"resource "t_x" "r" {}
output "o" { value = t_x.r.*.id }
output "p" { value = t_x.r.0.id }"#,
        )],
        &[
            "m.tf:output::o -> m.tf:resource::t_x::r",
            "m.tf:output::p -> m.tf:resource::t_x::r",
        ],
    ),
    (
        "validation",
        &[(
            "m.tf",
            r#"variable "a" {
 validation { condition = var.a > 1 }
}"#,
        )],
        &[],
    ),
    (
        "provisioner",
        &[(
            "m.tf",
            r#"variable "a" {}
resource "t_x" "r" {
 provisioner "local-exec" { command = "echo ${self.id} ${var.a}" }
 connection { host = var.a }
}"#,
        )],
        &["m.tf:resource::t_x::r -> m.tf:variable::a"],
    ),
    (
        "lifecycle",
        &[(
            "m.tf",
            r#"resource "t_x" "r" {}
resource "t_x" "tags" {}
resource "t_x" "s" {
 lifecycle {
  ignore_changes = [t_x.tags]
  replace_triggered_by = [t_x.r.id]
  precondition { condition = t_x.r.ok }
 }
}"#,
        )],
        &["m.tf:resource::t_x::s -> m.tf:resource::t_x::r"],
    ),
    (
        "check",
        &[(
            "m.tf",
            r#"variable "a" {}
check "h" {
 data "http" "x" {}
 assert { condition = data.http.x.ok && var.a }
}"#,
        )],
        &["m.tf:check::h -> m.tf:variable::a"],
    ),
    (
        "tofu",
        &[
            (
                "v.tofu",
                r#"variable "a" {}
"#,
            ),
            ("m.tofu", r#"output "o" { value = var.a }"#),
        ],
        &["m.tofu:output::o -> v.tofu:variable::a"],
    ),
    (
        "tofu_twin",
        &[
            (
                "m.tf",
                r#"variable "a" {}
output "o" { value = var.a }"#,
            ),
            (
                "m.tofu",
                r#"variable "a" {}
output "o" { value = var.a }"#,
            ),
        ],
        &[
            "m.tf:output::o -> m.tf:variable::a",
            "m.tofu:output::o -> m.tofu:variable::a",
        ],
    ),
    (
        "override",
        &[
            (
                "m.tf",
                r#"variable "a" {}
output "o" { value = var.a }"#,
            ),
            ("x_override.tf", r#"variable "a" { default = 1 }"#),
            ("z.tf", r#"output "p" { value = var.a }"#),
        ],
        &[
            "m.tf:output::o -> m.tf:variable::a",
            "z.tf:output::p -> m.tf:variable::a",
        ],
    ),
    (
        "tfvars",
        &[
            (
                "m.tf",
                r#"variable "a" {}
"#,
            ),
            (
                "terraform.tfvars",
                r"a = 1
",
            ),
        ],
        &[],
    ),
    (
        "terragrunt",
        &[
            (
                "x/terragrunt.hcl",
                r#"include "root" { path = find_in_parent_folders() }
locals { e = include.root.locals.z }
dependency "vpc" { config_path = "../vpc" }
inputs = { v = dependency.vpc.outputs.id, w = local.e }"#,
            ),
            (
                "y/terragrunt.hcl",
                r#"dependency "vpc" { config_path = "../vpc" }
locals { k = dependency.vpc.outputs.id }"#,
            ),
        ],
        &[
            "x/terragrunt.hcl:local::e -> x/terragrunt.hcl:include::root",
            "y/terragrunt.hcl:local::k -> y/terragrunt.hcl:dependency::vpc",
        ],
    ),
    (
        "packer",
        &[
            (
                "v.pkr.hcl",
                r#"variable "a" {}
local "l" { expression = var.a }"#,
            ),
            (
                "m.pkr.hcl",
                r#"source "amazon-ebs" "u" { n = "${local.l}-${var.a}" 
 z = data.amazon-ami.b.id }
data "amazon-ami" "b" {}
build { sources = ["source.amazon-ebs.u"] }"#,
            ),
        ],
        &[
            "m.pkr.hcl:source::amazon-ebs::u -> m.pkr.hcl:data::amazon-ami::b",
            "m.pkr.hcl:source::amazon-ebs::u -> v.pkr.hcl:local::l",
            "m.pkr.hcl:source::amazon-ebs::u -> v.pkr.hcl:variable::a",
            "v.pkr.hcl:local::l -> v.pkr.hcl:variable::a",
        ],
    ),
    (
        "packer_tf",
        &[
            (
                "v.pkr.hcl",
                r#"variable "a" {}
"#,
            ),
            ("m.tf", r#"output "o" { value = var.a }"#),
        ],
        &[],
    ),
    (
        "bake",
        &[(
            "docker-bake.hcl",
            r#"variable "TAG" {}
variable "K" {}
function "f" {
 params = [K]
 result = "${K}"
}
group "default" { targets = ["app"] }
target "base" { args = { K = "1" } }
target "app" {
 inherits = ["base"]
 tags = ["x:${TAG}", f(TAG)]
 contexts = { b = "target:base" }
}"#,
        )],
        &[
            "docker-bake.hcl:group::default -> docker-bake.hcl:target::app",
            "docker-bake.hcl:target::app -> docker-bake.hcl:function::f",
            "docker-bake.hcl:target::app -> docker-bake.hcl:target::base",
            "docker-bake.hcl:target::app -> docker-bake.hcl:variable::TAG",
        ],
    ),
    (
        "atlas",
        &[(
            "s.hcl",
            r#"schema "p" {}
table "u" {
 schema = schema.p
 column "id" {}
 primary_key { columns = [column.id] }
}
table "v" {
 schema = schema.p
 column "id" {}
 column "uid" {}
 foreign_key "f" {
 columns = [column.uid]
 ref_columns = [table.u.column.id]
 }
}"#,
        )],
        &[
            "s.hcl:foreign_key::f -> s.hcl:column::uid",
            "s.hcl:foreign_key::f -> s.hcl:table::u",
            "s.hcl:table::u -> s.hcl:column::id@4",
            "s.hcl:table::u -> s.hcl:schema::p",
            "s.hcl:table::v -> s.hcl:schema::p",
        ],
    ),
    (
        "nomad",
        &[(
            "j.nomad.hcl",
            r#"variable "img" {}
job "w" {
 group "g" {
 task "t" { config { image = var.img } }
 }
}"#,
        )],
        &["j.nomad.hcl:task::t -> j.nomad.hcl:variable::img"],
    ),
    (
        "test",
        &[
            (
                "m.tf",
                r#"variable "a" {}
resource "t_x" "r" {}
output "o" {}"#,
            ),
            (
                "tests/a.tftest.hcl",
                r#"run "setup" {
 module { source = "./tests/setup" }
 variables { n = 1 }
}
run "main" {
 variables { a = run.setup.id }
 assert { condition = t_x.r.id == output.o && var.a }
}"#,
            ),
            (
                "tests/setup/m.tf",
                r#"variable "n" {}
output "id" {}"#,
            ),
        ],
        &[
            "tests/a.tftest.hcl:run::main -> m.tf:output::o",
            "tests/a.tftest.hcl:run::main -> m.tf:resource::t_x::r",
            "tests/a.tftest.hcl:run::main -> m.tf:variable::a",
            "tests/a.tftest.hcl:run::main -> tests/a.tftest.hcl:run::setup",
            "tests/a.tftest.hcl:run::main -> tests/setup/m.tf:output::id",
            "tests/a.tftest.hcl:run::setup -> tests/setup/m.tf:variable::n",
        ],
    ),
    (
        "test_same_dir",
        &[
            ("m.tf", r#"output "o" {}"#),
            (
                "a.tftest.hcl",
                r#"run "main" {
 assert { condition = output.o }
}"#,
            ),
        ],
        &["a.tftest.hcl:run::main -> m.tf:output::o"],
    ),
    (
        "unlabelled_ident",
        &[(
            "m.tf",
            r"resource t_x r {}
output o { value = t_x.r.id }",
        )],
        &["m.tf:output::o -> m.tf:resource::t_x::r"],
    ),
    (
        "hyphen",
        &[(
            "m.tf",
            r#"variable "my-var" {}
resource "t_x" "a-b" {}
output "o" { value = "${var.my-var}${t_x.a-b.id}" }"#,
        )],
        &[
            "m.tf:output::o -> m.tf:resource::t_x::a-b",
            "m.tf:output::o -> m.tf:variable::my-var",
        ],
    ),
    (
        "minus",
        &[(
            "m.tf",
            r#"variable "a" {}
output "o" { value = var.a - 1 }
output "p" { value = max(var.a...) }"#,
        )],
        &[
            "m.tf:output::o -> m.tf:variable::a",
            "m.tf:output::p -> m.tf:variable::a",
        ],
    ),
    (
        "remote_state",
        &[(
            "m.tf",
            r#"data "terraform_remote_state" "n" {}
output "o" { value = data.terraform_remote_state.n.outputs.x }
output "x" {}"#,
        )],
        &["m.tf:output::o -> m.tf:data::terraform_remote_state::n"],
    ),
    (
        "dup",
        &[
            (
                "a.tf",
                r#"variable "a" {}
"#,
            ),
            (
                "b.tf",
                r#"variable "a" {}
"#,
            ),
            ("c.tf", r#"output "o" { value = var.a }"#),
        ],
        &[
            "c.tf:output::o -> a.tf:variable::a ?",
            "c.tf:output::o -> b.tf:variable::a ?",
        ],
    ),
    (
        "comment",
        &[(
            "m.tf",
            r#"variable "a" {}
# var.a
output "o" { value = 1 /* var.a */ }"#,
        )],
        &[],
    ),
    (
        "type_expr",
        &[(
            "m.tf",
            r#"variable "list" {}
variable "a" { type = map(object({ x = string, y = optional(list(string)) })) }"#,
        )],
        &[],
    ),
    (
        "multiline_paren",
        &[(
            "m.tf",
            r#"variable "a" {}
output "o" { value = try(
  var.a.b.c,
  null
) }"#,
        )],
        &["m.tf:output::o -> m.tf:variable::a"],
    ),
];

/// Every edge as `file:src -> file:dst`, with ` ?` after one that is not
/// `high` and `@line` after a name its file has twice.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        let p = tmp.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .current_dir(tmp.path())
        .args([".", "-t", "json", "-q"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let mut named: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for c in callables.values() {
        let key = (
            c["file"].as_str().unwrap(),
            c["qualified_name"].as_str().unwrap(),
        );
        *named.entry(key).or_default() += 1;
    }
    let node = |id: &serde_json::Value| {
        let c = &callables[id.as_str().unwrap()];
        let (file, name) = (
            c["file"].as_str().unwrap(),
            c["qualified_name"].as_str().unwrap(),
        );
        let path = doc["files"][file]["path"].as_str().unwrap();
        let line = if named[&(file, name)] > 1 {
            format!("@{}", c["start_line"])
        } else {
            String::new()
        };
        format!("{path}:{name}{line}")
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let sure = e["confidence"] == "high";
            let mark = if sure { "" } else { " ?" };
            format!("{} -> {}{mark}", node(&e["src"]), node(&e["dst"]))
        })
        .collect()
}

#[test]
fn hcl_references_reach_the_block_they_name() {
    let mut wrong = Vec::new();
    for (name, files, want) in ROWS {
        let got = edges(files);
        let want: BTreeSet<String> = want.iter().map(|e| e.to_string()).collect();
        if got != want {
            wrong.push(format!(
                "{name}: missing {:?}, extra {:?}",
                want.difference(&got).collect::<Vec<_>>(),
                got.difference(&want).collect::<Vec<_>>()
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Names of the dead-code findings, at any confidence.
fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(tmp.path().join(name), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .args(["--dead-code", "--no-graph", "--dead-code-format", "json"])
        .args(["--dead-code-confidence", "low"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn only_a_block_that_does_nothing_by_itself_can_be_dead() {
    let found = dead(&[(
        "main.tf",
        r#"variable "used" {}
variable "unused" {}
locals {
  used   = var.used
  unused = 1
}
data "aws_ami" "unused" {}
resource "aws_vpc" "main" { cidr_block = local.used }
output "id" { value = aws_vpc.main.id }
module "m" { source = "example/m/aws" }
"#,
    )]);
    let want = ["data::aws_ami::unused", "local::unused", "variable::unused"]
        .map(String::from)
        .into();
    assert_eq!(found, want);
}
