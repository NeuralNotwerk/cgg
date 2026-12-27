//! Verilog and SystemVerilog: instances, tasks and functions, packages,
//! classes, interfaces, and what `--dead-code` starts from.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(args)
        .args(["--jobs", "1"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

/// The edges of `files`, one `file:line -> file:line name confidence` each,
/// are `want` and no others.
#[track_caller]
fn edges_with(files: &[(&str, &str)], flags: &[&str], want: &[&str]) {
    let mut args = vec!["-t", "json", "--no-entry-nodes"];
    args.extend(flags);
    let doc = run(files, &args);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap_or("")];
    let file = |n: &serde_json::Value| {
        let path = &doc["files"][n["file"].as_str().unwrap_or("")]["path"];
        let path = path.as_str().unwrap_or("").replace('\\', "/");
        let known = files.iter().map(|(f, _)| *f);
        known
            .filter(|f| path.ends_with(&format!("/{f}")))
            .max_by_key(|f| f.len())
            .unwrap_or("")
    };
    let mut got: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}:{} -> {}:{} {} {}",
                file(node(&e["src"])),
                e["site_line"],
                file(node(&e["dst"])),
                node(&e["dst"])["start_line"],
                node(&e["dst"])["qualified_name"].as_str().unwrap_or(""),
                e["confidence"].as_str().unwrap_or("")
            )
        })
        .collect();
    got.sort();
    let mut want: Vec<String> = want.iter().map(|w| w.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
}

#[track_caller]
fn edges(files: &[(&str, &str)], want: &[&str]) {
    edges_with(files, &[], want);
}

/// The callables `--dead-code` reports, at any confidence.
fn dead(files: &[(&str, &str)]) -> Vec<String> {
    let args = "--no-graph --dead-code --dead-code-format json --dead-code-confidence low --include-tests";
    let args: Vec<&str> = args.split(' ').collect();
    let doc = run(files, &args);
    let mut out: Vec<String> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap_or("").to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn an_instance_reaches_its_module_whatever_its_form() {
    let src = "\
module leaf #(parameter W = 1)(input a, output b);
  assign b = a;
endmodule
module top;
  wire a, b;
  leaf u1(.a(a), .b(b));
  leaf #(.W(4)) u2(a, b);
  leaf u3[3:0](a, b);
  genvar i;
  generate for (i = 0; i < 4; i = i + 1) begin : g
    leaf u4(.*);
  end endgenerate
  leaf u5(
`ifdef X
    .a(a),
`endif
    .b(b));
  leaf_t value;
endmodule
";
    edges(
        &[("a.sv", src)],
        &[
            "a.sv:6 -> a.sv:1 leaf high",
            "a.sv:7 -> a.sv:1 leaf high",
            "a.sv:8 -> a.sv:1 leaf high",
            "a.sv:11 -> a.sv:1 leaf high",
            "a.sv:13 -> a.sv:1 leaf high",
        ],
    );
}

#[test]
fn an_instance_reaches_another_file_and_the_nearest_copy() {
    edges(
        &[
            ("p/top.v", "module top;\nleaf u();\nonly o();\nendmodule\n"),
            ("p/leaf.v", "module leaf; endmodule\n"),
            ("q/leaf.v", "module leaf; endmodule\n"),
            ("q/only.v", "module only; endmodule\n"),
        ],
        &[
            "p/top.v:2 -> p/leaf.v:1 leaf medium",
            "p/top.v:3 -> q/only.v:1 only high",
        ],
    );
}

#[test]
fn a_model_among_the_tests_is_a_guess_for_the_design() {
    edges(
        &[
            ("rtl/top.v", "module top;\nIBUF u();\nendmodule\n"),
            ("tests/cells.v", "module IBUF; endmodule\n"),
            ("tests/tb.v", "module tb;\nIBUF u();\nendmodule\n"),
        ],
        &[
            "rtl/top.v:2 -> tests/cells.v:1 IBUF medium",
            "tests/tb.v:2 -> tests/cells.v:1 IBUF high",
        ],
    );
}

#[test]
fn a_call_is_read_in_every_place_an_expression_or_statement_stands() {
    let src = "\
module m #(parameter N = 8, parameter W = clog2(N))(input clk, input [clog2(N):0] a);
  function integer clog2(input integer v);
    clog2 = v > 1 ? 1 + clog2(v / 2) : 0;
  endfunction
  task t; input x;
    if (x) u;
  endtask
  task u; endtask
  wire b = clog2(1);
  assign c = {clog2(2), 1'b0};
  always @(posedge clk)
    if (a) t(1);
    else u;
  initial begin
    case (a)
      0: u;
      default: t(clog2(3));
    endcase
    #10 u;
    c = a ? b : u;
  end
endmodule
";
    edges(
        &[("m.v", src)],
        &[
            "m.v:1 -> m.v:2 m.clog2 high",
            "m.v:1 -> m.v:2 m.clog2 high",
            "m.v:3 -> m.v:2 m.clog2 high",
            "m.v:6 -> m.v:8 m.u high",
            "m.v:9 -> m.v:2 m.clog2 high",
            "m.v:10 -> m.v:2 m.clog2 high",
            "m.v:12 -> m.v:5 m.t high",
            "m.v:13 -> m.v:8 m.u high",
            "m.v:16 -> m.v:8 m.u high",
            "m.v:17 -> m.v:2 m.clog2 high",
            "m.v:17 -> m.v:5 m.t high",
            "m.v:19 -> m.v:8 m.u high",
        ],
    );
}

#[test]
fn a_function_is_the_one_its_scope_sees() {
    let src = "\
module a;
  function f(input x); f = x; endfunction
  wire y = f(1);
endmodule
module b;
  function f(input x); f = x; endfunction
  wire y = f(1);
endmodule
module c;
  wire y = f(1);
endmodule
";
    edges(
        &[("m.v", src)],
        &["m.v:3 -> m.v:2 a.f high", "m.v:7 -> m.v:6 b.f high"],
    );
}

#[test]
fn a_package_member_is_reached_by_its_name_or_an_import() {
    let p = "\
package p;
  function int f(); return 1; endfunction
  function int h(); return 1; endfunction
endpackage
package q;
  import p::*;
  export p::f;
endpackage
";
    let t = "\
module by_name;
  int x = p::f();
endmodule
module by_import;
  import p::h;
  int x = h();
  int y = f();
endmodule
module by_star;
  import p::*;
  int x = f();
endmodule
module by_export;
  int x = q::f();
  int y = q::h();
endmodule
module own;
  import p::*;
  function int f(); return 2; endfunction
  int x = f();
endmodule
";
    edges(
        &[("p.sv", p), ("t.sv", t)],
        &[
            "t.sv:2 -> p.sv:2 p.f high",
            "t.sv:6 -> p.sv:3 p.h high",
            "t.sv:11 -> p.sv:2 p.f high",
            "t.sv:14 -> p.sv:2 p.f high",
            "t.sv:20 -> t.sv:19 own.f high",
        ],
    );
}

#[test]
fn an_included_file_stands_where_it_is_included() {
    edges(
        &[
            (
                "p.sv",
                "package p;\n`include \"a.svh\"\n`include \"b.svh\"\nendpackage\n",
            ),
            (
                "a.svh",
                "class a;\nfunction void f();\ng();\nendfunction\nendclass\n",
            ),
            ("b.svh", "function void g(); endfunction\n"),
            (
                "t.sv",
                "module t;\nimport p::*;\na x;\ninitial begin\nx.f();\np::g();\nend\nendmodule\n",
            ),
        ],
        &[
            "a.svh:3 -> b.svh:1 g high",
            "t.sv:5 -> a.svh:2 a.f high",
            "t.sv:6 -> b.svh:1 g high",
        ],
    );
}

#[test]
fn a_method_is_read_from_the_declared_type() {
    let src = "\
class base;
  function new(int a); endfunction
  function void both(); endfunction
  static function base make(); endfunction
endclass
class der extends base;
  function new();
    super.new(1);
  endfunction
  function void both();
    super.both();
    this.own();
  endfunction
  extern function void own();
endclass
function void der::own();
  both();
endfunction
class other;
  function void both(); endfunction
  function int size(); endfunction
endclass
module top;
  base b;
  der q[$];
  initial begin
    b = new(1);
    b.both();
    q[0].both();
    q[0].make().both();
    base::make();
    q.size();
    unknown.size();
  end
endmodule
";
    edges(
        &[("m.sv", src)],
        &[
            "m.sv:8 -> m.sv:2 base.new high",
            "m.sv:11 -> m.sv:3 base.both high",
            "m.sv:12 -> m.sv:16 der.own high",
            "m.sv:17 -> m.sv:10 der.both high",
            "m.sv:27 -> m.sv:2 base.new high",
            "m.sv:28 -> m.sv:3 base.both high",
            "m.sv:29 -> m.sv:10 der.both high",
            "m.sv:30 -> m.sv:3 base.both high",
            "m.sv:30 -> m.sv:4 base.make high",
            "m.sv:31 -> m.sv:4 base.make high",
        ],
    );
}

#[test]
fn what_an_outside_base_may_declare_is_no_certain_call() {
    let src = "\
function void helper(); endfunction
class item;
  function void go(); endfunction
endclass
class drv extends uvm_driver;
  item it;
  uvm_port p;
  function void run();
    helper();
    it.go();
    p.go();
    super.go();
  endfunction
endclass
";
    edges(
        &[("m.sv", src)],
        &[
            "m.sv:9 -> m.sv:1 helper medium",
            "m.sv:10 -> m.sv:3 item.go high",
        ],
    );
}

#[test]
fn a_hierarchical_name_goes_through_instances_and_interfaces() {
    let src = "\
interface bus(input clk);
  task send(input x); endtask
  modport m(import send);
endinterface
module sub;
  task run; endtask
endmodule
module dut(bus.m b);
  initial b.send(1);
endmodule
class drv;
  virtual bus v;
  task go();
    v.send(1);
  endtask
endclass
module top;
  sub u[1:0]();
  if (1) begin : g
    sub s();
  end
  initial begin
    u[0].run;
    g.s.run();
    top.u[1].run();
  end
endmodule
";
    edges(
        &[("m.sv", src)],
        &[
            "m.sv:9 -> m.sv:2 bus.send high",
            "m.sv:14 -> m.sv:2 bus.send high",
            "m.sv:18 -> m.sv:5 sub high",
            "m.sv:20 -> m.sv:5 sub high",
            "m.sv:23 -> m.sv:6 sub.run high",
            "m.sv:24 -> m.sv:6 sub.run high",
            "m.sv:25 -> m.sv:6 sub.run high",
        ],
    );
}

#[test]
fn words_that_look_like_calls_or_ends_are_none() {
    let src = "\
`define F(x) \\
  endmodule f(x)
module m;
  function f(input x); f = x; endfunction
  int a[];
  reg [3:0] v;
  initial begin
    $display(\"endmodule \\\" f(1)\"); // f(1)
    a = new[4];
    v = f2[1];
    `F(q)
    v = f(2);
  end
endmodule
module n;
  m u();
endmodule
";
    edges(
        &[("m.sv", src)],
        &["m.sv:12 -> m.sv:4 m.f high", "m.sv:16 -> m.sv:3 m high"],
    );
}

#[test]
fn a_verilog_file_may_use_a_systemverilog_word_as_a_name() {
    let src = "\
module tb;
  task expect;
    input x;
    if (x) $stop;
  endtask
  initial begin
    expect(1);
  end
endmodule
";
    edges(&[("tb.v", src)], &["tb.v:7 -> tb.v:2 tb.expect high"]);
}

#[test]
fn each_generate_block_has_functions_of_its_own() {
    let src = "\
module m;
  if (P) begin
    wire a = f(1);
    function f(input x); f = x; endfunction
  end else begin
    wire a = f(2);
    function f(input x); f = !x; endfunction
  end
endmodule
";
    edges(
        &[("m.sv", src)],
        &["m.sv:3 -> m.sv:4 m.f high", "m.sv:6 -> m.sv:7 m.f high"],
    );
}

#[test]
fn verilog_and_vhdl_instantiate_each_other() {
    let vhdl = "\
entity ent is port (a : in bit); end entity;
architecture rtl of ent is
  component vmod port (a : in bit); end component;
begin
  u : vmod port map (a => a);
end architecture;
";
    edges(
        &[
            ("e.vhd", vhdl),
            ("t.v", "module t;\nEnt u(.a(1));\nendmodule\n"),
            ("m.v", "module vmod(input a);\nendmodule\n"),
        ],
        &[
            "e.vhd:1 -> e.vhd:2 ent.rtl high",
            "e.vhd:5 -> m.v:1 vmod high",
            "t.v:2 -> e.vhd:1 ent high",
        ],
    );
}

#[test]
fn a_bound_module_is_an_instance_of_its_target() {
    let src = "\
module chk(input a);
endmodule
module dut(input a);
endmodule
bind dut chk c(.a(a));
";
    edges(&[("m.sv", src)], &["m.sv:3 -> m.sv:1 chk high"]);
}

#[test]
fn an_uncalled_task_is_dead_and_an_override_is_not() {
    let src = "\
virtual class b;
  pure virtual task r();
  virtual function void n(); endfunction
  function void nv(); endfunction
endclass
class c extends b;
  task r(); endtask
  function void n(); endfunction
  function void nv(); endfunction
endclass
class test extends uvm_test;
  task run_phase(uvm_phase phase); endtask
endclass
module tb;
  b x;
  task unused; endtask
  task sv_t; endtask
  export \"DPI-C\" task sv_t;
  initial begin
    x.r();
    x.n();
    x.nv();
  end
endmodule
module with_ports(input a);
endmodule
";
    assert_eq!(dead(&[("m.sv", src)]), ["c.nv", "tb.unused", "with_ports"]);
}
