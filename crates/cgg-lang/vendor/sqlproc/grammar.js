/**
 * A dialect-agnostic SQL token grammar for cgg's SQL plugin: comments,
 * strings, quoted identifiers, numbers, words and punctuation. Procedural
 * SQL (Db2 SQL PL, PL/pgSQL, T-SQL, PL/SQL) shares this lexical layer; the
 * plugin reads definitions and calls off the token stream, so one grammar
 * serves every dialect without one parser per dialect.
 */
module.exports = grammar({
  name: 'sqlproc',
  extras: _ => [/\s/],
  rules: {
    source_file: $ => repeat($._token),
    _token: $ => choice(
      $.comment,
      $.string,
      $.quoted_identifier,
      $.number,
      $.word,
      $.punct,
    ),
    comment: _ => token(choice(
      seq('--', /[^\n]*/),
      seq('/*', /[^*]*\*+([^/*][^*]*\*+)*/, '/'),
    )),
    // `'it''s'`, `N'…'`, `E'…'` (the prefix is a word token before it).
    string: _ => token(seq("'", repeat(choice(/[^']/, "''")), "'")),
    // `"Name"`, `[dbo]`, `` `name` ``.
    quoted_identifier: _ => token(choice(
      seq('"', /[^"\n]*/, '"'),
      seq('[', /[A-Za-z_@#$ ][^\]\n]*/, ']'),
      seq('`', /[^`\n]*/, '`'),
    )),
    number: _ => /\d+(\.\d+)?/,
    // `$$` (a PL/pgSQL body quote), `@var`, `@@ROWCOUNT`, `#tmp` and
    // `##global` are words; a lone `@` (the Db2 terminator) is punct.
    word: _ => /(@@?|##?)?[A-Za-z_$][A-Za-z0-9_$#]*/,
    punct: _ => /[^\sA-Za-z0-9_$'"`\[]|\[/,
  },
});
