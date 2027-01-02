"""The Python side of the Rust core: results, values, references and errors.

The schema rules themselves are tested in crates/binscheme.
"""

import pickle
import subprocess
import sys
from pathlib import Path

import pytest

from binscheme_parser import SchemaError, load, loads
from binscheme_parser import data_structures as ds

REPOSITORY = Path(__file__).parent.parent


def test_comments_and_semicolons_after_definitions():
    schema = loads("// line\nenum E : uint8_be { A = 1, };\n/* block */ scheme S { E e; };")
    assert schema.schemes["S"].fields["e"].type == ds.EnumType("E")


def test_body_keeps_order_and_nesting():
    schema = loads(
        "scheme S { uint8_be a; if (a == 1) { if (a < 2) { uint8_be b; } uint8_be c; }"
        " else { uint8_be d; } uint8_be z; }"
    )
    scheme = schema.schemes["S"]
    first, chain, last = scheme.body
    assert (first.name, last.name) == ("a", "z")
    assert list(scheme.fields) == ["a", "z"]
    nested, c = chain.branches[0].body
    assert list(nested.branches[0].fields) == ["b"]
    assert c.name == "c"
    assert chain.branches[1].condition is None
    assert [f.name for f in scheme.iter_fields()] == ["a", "b", "c", "d", "z"]


def test_separate_if_chains_stay_separate():
    schema = loads(
        "scheme S { uint8_be a; if (a == 1) { uint8_be b; }"
        " if (a == 2) { uint8_be c; } else { uint8_be d; } }"
    )
    assert [len(c.branches) for c in schema.schemes["S"].body[1:]] == [1, 2]


def test_condition_precedence():
    schema = loads(
        "scheme S { uint8_be a; uint8_be b; if (a == 1 || a == 2 && b == 3) { uint8_be c; } }"
    )
    a, b = ds.FieldReference("a"), ds.FieldReference("b")
    assert schema.schemes["S"].body[2].branches[0].condition == ds.Expression(
        ds.Expression(a, "==", 1),
        "||",
        ds.Expression(ds.Expression(a, "==", 2), "&&", ds.Expression(b, "==", 3)),
    )


def test_field_paths_are_not_enum_members():
    schema = loads(
        "scheme H { uint8_be n; }"
        " scheme S { H h; array<uint8_be, $h.n> x; if (h.n == 1) { uint8_be y; } }"
    )
    _, array, conditional = schema.schemes["S"].body
    assert array.type.size == ds.FieldReference("h.n")
    assert conditional.branches[0].condition.left == ds.FieldReference("h.n")


def test_types():
    schema = loads("scheme S { int16_le a; float32 b; float64_le c; bit3 d; string_utf16_le<4> e; }")
    assert [f.type for f in schema.schemes["S"].body] == [
        ds.IntegerType(16, True, "le"),
        ds.FloatType(32, "be"),
        ds.FloatType(64, "le"),
        ds.BitType(3),
        ds.StringType("string_utf16_le", 4),
    ]


def test_types_for_streams_of_bits():
    schema = loads(
        "packed scheme S(w) { float16_le a; uint32_vlq b; int64_sqlite c; bit<5> d; bit<$w> e;"
        " sbit<5> f; unary g; rice<$w> h; array<unary, 2> i; } scheme T { uint8_be x; }"
        " scheme U { array<T, 2> ts; let n = count(ts); let m = previous(n, 0) + 1; }"
    )
    size = ds.FieldReference("w")
    assert [f.type for f in schema.schemes["S"].body] == [
        ds.FloatType(16, "le"),
        ds.VarintType(32, False, "vlq"),
        ds.VarintType(64, True, "sqlite"),
        ds.BitType(5),
        ds.SizedBitType(False, size),
        ds.SizedBitType(True, 5),
        ds.UnaryType(),
        ds.RiceType(size),
        ds.ArrayType(ds.UnaryType(), 2),
    ]
    assert schema.schemes["S"].packed and not schema.schemes["T"].packed
    n, m = schema.schemes["U"].iter_variables()
    assert n.value == ds.FunctionCall("count", [ds.FieldReference("ts")])
    assert m.value.left == ds.FunctionCall("previous", [ds.FieldReference("n"), 0])


def test_defaults():
    schema = loads(
        "enum E : int8_be { LOW = -1 }"
        " scheme S { uint8_be a = 3; int8_be b = -1; bit1 c = true; float32 d = 1.5;"
        ' string_utf8<8> e = "한글"; E f = E.LOW; uint64_be g = 18446744073709551615; uint8_be h; }'
    )
    defaults = [f.default for f in schema.schemes["S"].body]
    assert defaults == [3, -1, 1, 1.5, "한글", ds.EnumMemberReference("E.LOW"), 2**64 - 1, None]
    assert type(defaults[0]) is int
    assert schema.enums["E"].values == {"LOW": -1}


def test_instances():
    schema = loads(
        "enum E : uint8_be { X = 1 } scheme P { uint8_be x; }"
        " scheme S { P p; bit1 flag; E e; float32 f; uint8_be n; }"
        " S empty; S a = { p = { x = 1 }, flag = true, e = E.X, f = 1.5 }; S b = a { n = 2 };"
    )
    values = {"p": {"x": 1}, "flag": 1, "e": ds.EnumMemberReference("E.X"), "f": 1.5}
    assert schema.instances["empty"].values == {}
    assert schema.instances["a"].values == values
    assert schema.instances["b"].values == {**values, "n": 2}


@pytest.mark.parametrize(
    "text",
    [
        "scheme S { Missing x; }",
        "scheme S { array<uint8_be, $n> x; }",
        "scheme S { S s; }",
        "scheme S { uint8_be a; uint8_be a; }",
        "scheme S { uint8_be a; } scheme S { uint8_be a; }",
        "enum E : uint8_be { A = 1, A = 2 }",
        "enum E : uint8_be { A = 999 }",
        "enum E : float32 { A = 1 }",
        "scheme S { bit65 a; }",
        "scheme S { uint8_be a; else { uint8_be b; } }",
    ],
)
def test_invalid_schemas_are_rejected(text):
    with pytest.raises(SchemaError):
        loads(text)


def test_imports(tmp_path):
    (tmp_path / "shared").mkdir()
    (tmp_path / "shared" / "types.binscheme").write_text("scheme P { uint8_be x; }")
    main = tmp_path / "main.binscheme"
    main.write_text('import "shared/types.binscheme"; scheme S { P p; }')
    for path in (main, str(main)):
        assert list(load(path).schemes) == ["P", "S"]


def test_error_in_an_imported_file(tmp_path):
    (tmp_path / "bad.binscheme").write_text("// 한글\nscheme S { Nope x; }", encoding="utf-8")
    main = tmp_path / "main.binscheme"
    main.write_text('import "bad.binscheme";')
    with pytest.raises(SchemaError) as caught:
        load(main)
    error = caught.value
    assert Path(error.file).name == "bad.binscheme"
    assert (error.line, error.column) == (2, 12)
    assert error.message == "unknown type `Nope`"
    assert str(error) == f"{error.file}:2:12: unknown type `Nope`"
    assert str(pickle.loads(pickle.dumps(error))) == str(error)


def test_missing_files(tmp_path):
    with pytest.raises(FileNotFoundError):
        load(tmp_path / "missing.binscheme")
    main = tmp_path / "main.binscheme"
    main.write_text('import "missing.binscheme";')
    with pytest.raises(SchemaError, match="missing.binscheme"):
        load(main)


def test_grammar_checker_exit_code(tmp_path):
    bad = tmp_path / "bad.binscheme"
    bad.write_text("scheme S { Nope x; }")
    good = REPOSITORY / "tests" / "fixtures" / "network.binscheme"
    for path, code in ((good, 0), (bad, 1), (tmp_path / "missing", 1)):
        command = [sys.executable, str(REPOSITORY / "grammar_checker.py"), str(path)]
        assert subprocess.run(command, capture_output=True).returncode == code


def test_model_of_calculated_layouts():
    schema = loads(
        """
        scheme E { uint8_be t; }
        scheme B(a) { string_utf8<until 0> s; }
        scheme S {
            const uint8_be n = 2;
            endian = le;
            uint16_dyn x;
            array<E, until (t == 0)> es;
            sized<B($n + 1), $n - 1> b;
            at ($n) string_utf8<...> rest;
        }
        """
    )
    n = ds.FieldReference("n")
    byte = ds.IntegerType(8, False, "be")
    assert schema.schemes["B"].parameters == ["a"]
    assert schema.schemes["S"].body == [
        ds.Field("n", byte, 2, constant=True),
        ds.EndianStatement("le"),
        ds.Field("x", ds.IntegerType(16, False, "dyn")),
        ds.Field(
            "es",
            ds.ArrayType(
                ds.SchemeType("E"),
                ds.Until(ds.Expression(ds.FieldReference("t"), "==", 0)),
            ),
        ),
        ds.Field(
            "b",
            ds.SizedType(
                ds.SchemeType("B", [ds.Expression(n, "+", 1)]), ds.Expression(n, "-", 1)
            ),
        ),
        ds.Field("rest", ds.StringType("string_utf8", ds.Rest()), offset=n),
    ]
    assert [f.name for f in schema.schemes["S"].iter_fields()][:2] == ["n", "x"]
    assert list(schema.schemes["S"].fields) == ["n", "x", "es", "b", "rest"]


def test_elements_and_functions():
    schema = loads(
        """
        scheme E { uint8_be size; }
        scheme S {
            array<E, 2> es;
            array<array<uint8_be, $es[index()].size>, 2> parts;
            at (end() - 1) uint8_be last;
            if (es[0].size == 1) { array<uint8_be, remaining()> rest; }
        }
        """
    )
    _, parts, last, conditional = schema.schemes["S"].body
    index = ds.FunctionCall("index")
    assert parts.type.element_type.size == ds.ElementReference("es", index, "size")
    assert last.offset == ds.Expression(ds.FunctionCall("end"), "-", 1)
    branch = conditional.branches[0]
    assert branch.condition.left == ds.ElementReference("es", 0, "size")
    assert branch.fields["rest"].type.size == ds.FunctionCall("remaining")


def test_calculated_variables_are_not_fields():
    schema = loads(
        """
        scheme S {
            uint8_be a;
            string_utf8<3> t;
            let _b = a ? number(t) : 2;
            if (_b > 1) { let c = a + 1; uint8_be d; }
            let e = number(t, 8);
        }
        """
    )
    scheme = schema.schemes["S"]
    a, t = ds.FieldReference("a"), ds.FieldReference("t")
    hidden = ds.Variable("_b", ds.Choice(a, ds.FunctionCall("number", [t, 10]), 2))
    assert scheme.body[2] == hidden
    assert hidden.hidden and not scheme.variables["e"].hidden
    assert list(scheme.fields) == ["a", "t"]
    assert list(scheme.variables) == ["_b", "e"]
    assert [f.name for f in scheme.iter_fields()] == ["a", "t", "d"]
    assert [v.name for v in scheme.iter_variables()] == ["_b", "c", "e"]
    assert scheme.variables["e"].value == ds.FunctionCall("number", [t, 8])
    assert scheme.body[3].branches[0].variables["c"].value == ds.Expression(a, "+", 1)
