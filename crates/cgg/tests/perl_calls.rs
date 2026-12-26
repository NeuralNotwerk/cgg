//! Perl: qualified calls, the forms the grammar loses the rest of a file
//! on, and method calls on the invocant, on objects and through `@ISA`.

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

/// Every edge as `"caller -> callee confidence"`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .args(["-q", "-t", "json", "--no-entry-nodes"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {}",
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_qualified_name_is_called_whole() {
    let got = edges(&[(
        "a.pl",
        "package Foo; sub bar { 1 }
package main;
sub foo { 1 }
sub a1 { &Foo::bar(1) }
sub a2 { Foo::bar; }
sub a3 { my $x = \\&Foo::bar; $x }
sub a4 { goto &Foo::bar }
sub a5 { &main::foo(1) }
sub a6 { ::foo(1) }
sub a7 { &foo; }
sub a8 { my $foo = 1; foo($foo) }
",
    )]);
    let want = set(&[
        "main::a1 -> Foo::bar high",
        "main::a2 -> Foo::bar high",
        "main::a3 -> Foo::bar high",
        "main::a4 -> Foo::bar high",
        "main::a5 -> main::foo high",
        "main::a6 -> main::foo high",
        "main::a7 -> main::foo high",
        "main::a8 -> main::foo high",
    ]);
    assert_eq!(got, want);
}

#[test]
fn a_built_in_is_never_the_packages_sub() {
    let got = edges(&[
        (
            "K.pm",
            "package K;
sub open { 1 } sub log { 1 } sub dump { 1 }
sub bare { open(my $f, 'x'); log(2); dump(1) }
sub amp { &open(1); &log(1) }
sub method { my $self = shift; $self->open }
sub full { K::open(1) }
",
        ),
        (
            "T.pm",
            "package T; our @EXPORT_OK = qw(time); sub time { 1 }\n",
        ),
        ("U.pm", "package U; use T qw(time); sub now { time() }\n"),
        ("V.pm", "package V; use T; sub now { time() }\n"),
    ]);
    let want = set(&[
        "K::bare -> K::dump high",
        "K::amp -> K::open high",
        "K::amp -> K::log high",
        "K::method -> K::open high",
        "K::full -> K::open high",
        "U::now -> T::time high",
    ]);
    assert_eq!(got, want);
}

#[test]
fn an_export_list_may_hold_variables() {
    let got = edges(&[
        (
            "M.pm",
            "package M; our @EXPORT = qw(a1 $v @w); our @EXPORT_OK = ('b1');
sub a1 { 1 } sub b1 { 1 }
",
        ),
        (
            "N.pm",
            "package N; our @EXPORT = (@SUBS, 'c1'); our @EXPORT_OK = ('d1');
sub c1 { 1 } sub d1 { 1 } sub e1 { 1 }
",
        ),
        ("x.pl", "use M; sub t1 { a1(); b1() }\n"),
        ("y.pl", "use N; sub t2 { e1() }\n"),
        ("z.pl", "use M qw($v b1); sub t3 { a1(); b1() }\n"),
    ]);
    let want = set(&["t1 -> M::a1 high", "t2 -> N::e1 high", "t3 -> M::b1 high"]);
    assert_eq!(got, want);
}

/// Each of these made the grammar drop the subs after it.
#[test]
fn everyday_forms_keep_the_rest_of_the_file() {
    let forms = [
        "sub p($$;@) { 1 }",
        "sub p :Local :Args(0) { 1 }",
        "my $c = sub ($x, $y = 1) { $x };",
        "sub p ($self, @) { 1 }",
        "use feature 'try'; sub p { try { 1 } catch ($e) { 2 } }",
        "my %h = (y => 1, s => 2); $h{s}; $h{y};",
        "my @p = split /=/, $x; my $ok = $x =~ /[#!'\"]/;",
        "my $v = $h->{a} // 80;",
        "my $t = f(<<X, 1);\nit's { text\nX\n",
        "print <<\"A\" . <<'B';\n{ a\nA\n{ b\nB\n",
        "my $c = '\\\\'; my $n = \"$#{ $x }\";",
        "=pod\n\nit's {\n\n=cut\n",
        "for (my $i = 0; ; $i++) { last }",
        "use lib 'a', 'b';",
        "$h->{cb}(1);",
        "my $n = $x->@*; my $v = config->{port};",
        "my $q = { -and => [1] };",
        "$h{lc $x}{lc $y} = 1;",
        "sub p { my $f = &{ 'A::b' }($c, 1); return $f }",
        "*{\"main::x\"} = sub { 1 };",
        "sub x { 1 }",
        "if ($a =~ m\\^b/\\) { 1 }",
        r"$x =~ tr/\\/\//; $x =~ y{\\}{/}d;",
    ];
    for form in forms {
        let src = format!("{form}\nsub callee {{ 1 }}\nsub caller1 {{ callee() }}\n");
        let got = edges(&[("a.pl", src.as_str())]);
        assert!(got.contains("caller1 -> callee high"), "{form}\n{got:?}");
    }
    // The end of the program is still its end.
    let got = edges(&[("a.pl", "sub f { 1 }\n__END__\nsub g { f() }\n")]);
    assert_eq!(got, set(&[]));
}

#[test]
fn the_invocant_is_the_object_the_sub_was_called_on() {
    let got = edges(&[(
        "P.pm",
        "package P;
sub render { 1 }
sub first { my $self = shift; $self->render }
sub list { my ($class, %o) = @_; $class->render }
sub late { my %o; return if $o{x}; my $self = shift; $self->render }
sub alt { my $self = shift || P->new2; my $class = ref($self) || $self; $class->render }
sub taken { my $x = shift; my $self = shift; $self->render }
sub direct { shift->render }
sub node { my $node = shift; $node->render }
sub closure { my $self = shift; return sub { $self->render } }
sub inner { return sub { my $self = shift; $self->render } }
sub other { return sub { my $x = shift; $x->render } }
sub handler { return sub { shift->render } }
sub again { my $self = shift; $self = $self->{parent}; $self->render }
sub text { my $self = shift; return \"a @{[ $self->render ]} render(1)\" }
",
    )]);
    let want = set(&[
        "P::first -> P::render high",
        "P::list -> P::render high",
        "P::late -> P::render high",
        "P::alt -> P::render high",
        "P::direct -> P::render high",
        "P::node -> P::render medium",
        "P::closure -> P::render high",
        "P::inner -> P::render medium",
        // The tree's one `render`, by name.
        "P::handler -> P::render medium",
        "P::again -> P::render medium",
        "P::text -> P::render high",
    ]);
    assert_eq!(got, want);
}

#[test]
fn an_object_is_of_the_class_that_made_it() {
    let got = edges(&[
        (
            "Node.pm",
            "package Node;
sub new { my $class = shift; my $self = bless {}, $class; $self->_init; $self }
sub _init { 1 }
sub path { 1 }
",
        ),
        (
            "Leaf.pm",
            "package Leaf; use parent 'Node';
sub new { my $class = shift; my $self = $class->SUPER::new(@_); $self->grow; $self }
sub grow { 1 }
",
        ),
        ("Entry.pm", "package Entry; sub new { bless {}, shift } sub path { 1 }\n"),
        (
            "T.pm",
            "package T;
sub new { my $self = bless {}, shift; $self->{n} = Node->new; $self->{m} = Node->new; $self }
sub put { my $self = shift; $self->{m} = shift }
sub one { my $x = Leaf->new; $x->path }
sub chain { Node->new(1)->path }
sub indirect { my $x = new Node(1); $x->path }
sub quoted { 'Node'->path }
sub field { my $self = shift; $self->{n}->path }
sub two { my $x = Node->new; $x = Entry->new if @_; $x->path }
sub param { my ($self, $x) = @_; $x->path }
sub each1 { my $x = Node->new; for my $x (@_) { $x->path } }
sub mixed { my $self = shift; $self->{m}->path }
sub outside { my $x = Lib::Node->new; $x->path }
",
        ),
    ]);
    let made = |s: &String| !s.contains("::new ") && s.starts_with("T::");
    let got: BTreeSet<String> = got.into_iter().filter(made).collect();
    let want = set(&[
        "T::one -> Node::path high",
        "T::chain -> Node::path high",
        "T::indirect -> Node::path high",
        "T::quoted -> Node::path high",
        // Another file may store something else in the field.
        "T::field -> Node::path medium",
    ]);
    // Of an object of an unsettled class, a guess at most.
    let high: BTreeSet<String> = got
        .iter()
        .filter(|e| e.ends_with("high") || e.starts_with("T::field"))
        .cloned()
        .collect();
    assert_eq!(high, want, "{got:?}");
}

#[test]
fn methods_are_found_through_the_bases() {
    let got = edges(&[
        (
            "A.pm",
            "package A; sub a { 1 } sub go { my $self = shift; $self->want }\n",
        ),
        ("B.pm", "package B; sub b { 1 }\n"),
        (
            "K.pm",
            "package K; use parent -norequire, 'A', 'B';
sub want { 1 }
sub t { my $self = shift; $self->a; $self->b; $self->B::b(1); __PACKAGE__->b }
sub go { my $self = shift; $self->next::method(@_) }
",
        ),
        (
            "L.pm",
            "package L; push @ISA, 'B'; sub t { my $self = shift; $self->b }\n",
        ),
        (
            "D.pm",
            "package D; sub AUTOLOAD { 1 } sub t { D->missing; D->new; D->can('x') }\n",
        ),
        (
            "Q.pm",
            "package Q; sub A::late { mine() } sub mine { 1 } sub t { A->late }\n",
        ),
    ]);
    let want = set(&[
        "K::t -> A::a high",
        "K::t -> B::b high",
        "K::go -> A::go high",
        "L::t -> B::b high",
        // A base calls what only its subclass defines.
        "A::go -> K::want medium",
        "D::t -> D::AUTOLOAD medium",
        "A::late -> Q::mine high",
        "Q::t -> A::late high",
    ]);
    assert_eq!(got, want);
}

#[test]
fn a_script_calls_its_own_subs() {
    let got = edges(&[
        ("x/a.pl", "sub foo { 1 } sub go { main::foo() }\n"),
        (
            "y/b.pl",
            "sub foo { 1 } sub went { main::foo(); Lib::Foo->foo }\n",
        ),
    ]);
    assert_eq!(got, set(&["go -> foo high", "went -> foo high"]));
}

#[test]
fn a_replacement_that_is_code_calls() {
    let got = edges(&[(
        "a.pl",
        "sub f { 1 }
sub code { $_[0] =~ s/(x)/f($1)/ge }
sub text { $_[0] =~ s/(x)/f($1)/g }
",
    )]);
    assert_eq!(got, set(&["code -> f high"]));
}

#[test]
fn a_package_ends_with_the_block_it_is_written_in() {
    let got = edges(&[(
        "a.pl",
        "{ package Loc; sub z { zz() } sub zz { 1 } }
{
  package Two;
  sub z { zz() }
  sub zz { 2 }
}
sub zz { 3 }
sub after { zz(); Loc::zz(); }
",
    )]);
    assert_eq!(
        got,
        set(&[
            "Loc::z -> Loc::zz high",
            "Two::z -> Two::zz high",
            "after -> Loc::zz high",
            "after -> zz high",
        ])
    );
}
