use crate::ast::*;
use crate::error::{Error, Pos, Result};
use crate::lexer::{tokenize, Token};
use crate::model::{
    BaseType, Encoding, Endian, Function, IntegerType, Operator, VarintEncoding, VarintType,
};

/// Limits how deeply conditionals, types, values and parentheses nest, so that a
/// schema file cannot overflow the stack.
const MAX_NESTING: usize = 128;
/// Limits the operators in one expression, for the same reason.
const MAX_OPERATORS: usize = 500;

const KEYWORDS: [&str; 7] = ["import", "enum", "scheme", "if", "else", "true", "false"];

pub fn parse(source: &str) -> Result<File> {
    let mut parser = Parser {
        tokens: tokenize(source)?,
        next: 0,
        nesting: 0,
    };
    parser.file()
}

struct Parser {
    tokens: Vec<(Token, Pos)>,
    next: usize,
    nesting: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.next].0
    }

    fn pos(&self) -> Pos {
        self.tokens[self.next].1
    }

    fn bump(&mut self) -> Token {
        let token = self.peek().clone();
        // The last token is `End`; it is never passed.
        if self.next + 1 < self.tokens.len() {
            self.next += 1;
        }
        token
    }

    fn expected<T>(&self, what: &str) -> Result<T> {
        let found = self.peek().describe();
        Err(Error::syntax(
            self.pos(),
            format!("expected {what}, found {found}"),
        ))
    }

    fn at(&self, symbol: &str) -> bool {
        matches!(self.peek(), Token::Symbol(s) if *s == symbol)
    }

    /// Looks at the token after the next one, or further ahead.
    fn peek_after(&self, distance: usize) -> &Token {
        let last = self.tokens.len() - 1;
        &self.tokens[last.min(self.next + distance)].0
    }

    fn at_word(&self, word: &str) -> bool {
        matches!(self.peek(), Token::Ident(s) if s == word)
    }

    fn eat(&mut self, symbol: &str) -> bool {
        let found = self.at(symbol);
        if found {
            self.bump();
        }
        found
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.at_word(word);
        if found {
            self.bump();
        }
        found
    }

    fn expect(&mut self, symbol: &str) -> Result<()> {
        if self.eat(symbol) {
            Ok(())
        } else {
            self.expected(&format!("`{symbol}`"))
        }
    }

    fn name(&mut self, what: &str) -> Result<Name> {
        let pos = self.pos();
        match self.peek() {
            Token::Ident(text) if KEYWORDS.contains(&text.as_str()) => Err(Error::syntax(
                pos,
                format!("expected {what}, but `{text}` is a keyword"),
            )),
            Token::Ident(text) => {
                let text = text.clone();
                self.bump();
                Ok(Name { text, pos })
            }
            _ => self.expected(what),
        }
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.nesting == MAX_NESTING {
            return Err(Error::syntax(
                self.pos(),
                format!("nested more than {MAX_NESTING} levels deep"),
            ));
        }
        self.nesting += 1;
        let result = parse(self);
        self.nesting -= 1;
        result
    }

    fn file(&mut self) -> Result<File> {
        let mut imports = Vec::new();
        while self.eat_word("import") {
            let pos = self.pos();
            let Token::String(text) = self.peek().clone() else {
                return self.expected("a path in quotes");
            };
            self.bump();
            self.expect(";")?;
            imports.push(Name { text, pos });
        }
        let mut definitions = Vec::new();
        while *self.peek() != Token::End {
            definitions.push(self.definition()?);
        }
        Ok(File {
            imports,
            definitions,
        })
    }

    fn definition(&mut self) -> Result<Definition> {
        if self.at_word("import") {
            return Err(Error::syntax(
                self.pos(),
                "imports must come before every definition",
            ));
        }
        // `packed` is only a word of its own here, so it can still be a name.
        let packed = self.at_word("packed")
            && matches!(self.peek_after(1), Token::Ident(word) if word == "scheme")
            && matches!(self.peek_after(2), Token::Ident(_));
        if packed {
            self.bump();
        }
        if self.eat_word("scheme") {
            let name = self.definition_name("a scheme name")?;
            let mut parameters = Vec::new();
            if self.eat("(") {
                if name.text == "at" {
                    return Err(Error::syntax(
                        name.pos,
                        "a scheme with parameters cannot have the name `at`",
                    ));
                }
                loop {
                    parameters.push(self.name("the name of a parameter")?);
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect(")")?;
            }
            let body = self.body()?;
            self.eat(";");
            return Ok(Definition::Scheme(Scheme {
                name,
                parameters,
                packed,
                body,
            }));
        }
        if self.eat_word("enum") {
            let definition = self.enumeration()?;
            if definition.name.text == "let" {
                return Err(Error::syntax(
                    definition.name.pos,
                    "an enum cannot have the name `let`",
                ));
            }
            self.eat(";");
            return Ok(Definition::Enum(definition));
        }
        let scheme = self.name("`scheme`, `enum` or an instance")?;
        let name = self.definition_name("an instance name")?;
        let mut base = None;
        let mut values = Vec::new();
        if self.eat("=") {
            if !self.at("{") {
                base = Some(self.name("`{` or the name of an instance")?);
            }
            values = self.map()?;
        }
        self.expect(";")?;
        Ok(Definition::Instance(Instance {
            scheme,
            name,
            base,
            values,
        }))
    }

    /// Built-in types cannot be redefined: `uint8_be x;` must have one meaning.
    fn definition_name(&mut self, what: &str) -> Result<Name> {
        let name = self.name(what)?;
        if name.text == "array"
            || string_encoding(&name.text).is_some()
            || primitive_type(&name.text).is_some()
        {
            return Err(Error::syntax(
                name.pos,
                format!("`{}` is a built-in type", name.text),
            ));
        }
        Ok(name)
    }

    fn enumeration(&mut self) -> Result<Enum> {
        let name = self.definition_name("an enum name")?;
        self.expect(":")?;
        let base = match self.peek() {
            Token::Ident(text) => primitive_type(text),
            _ => None,
        };
        let base_type = match base {
            Some(TypeKind::Integer(ty)) => BaseType::Integer(ty),
            Some(TypeKind::Varint(ty)) => BaseType::Varint(ty),
            _ => return self.expected("an integer type"),
        };
        self.bump();
        self.expect("{")?;
        let mut members = Vec::new();
        loop {
            let member = self.name("an enum member")?;
            self.expect("=")?;
            members.push((member, self.integer()?));
            if !self.eat(",") || self.at("}") {
                break;
            }
        }
        self.expect("}")?;
        Ok(Enum {
            name,
            base_type,
            members,
        })
    }

    fn integer(&mut self) -> Result<i128> {
        let negative = self.eat("-");
        let Token::Integer(value) = *self.peek() else {
            return self.expected("an integer");
        };
        self.bump();
        Ok(if negative { -value } else { value })
    }

    fn body(&mut self) -> Result<Vec<Item>> {
        self.expect("{")?;
        let mut items = Vec::new();
        loop {
            if self.at_word("else") {
                return Err(Error::syntax(
                    self.pos(),
                    "`else` without an `if` right before it",
                ));
            }
            items.push(if self.eat_word("if") {
                Item::Conditional(self.nested(Self::conditional)?)
            } else if self.at_word("endian") && *self.peek_after(1) == Token::Symbol("=") {
                Item::Endian(self.endian()?)
            } else if self.at_variable() {
                Item::Variable(self.variable()?)
            } else {
                Item::Field(self.field()?)
            });
            if self.eat("}") {
                return Ok(items);
            }
        }
    }

    /// Whether `let name =` follows. `let` is not reserved: this would only mean something
    /// else if an enum had the name `let`.
    fn at_variable(&self) -> bool {
        self.at_word("let")
            && matches!(self.peek_after(1), Token::Ident(_))
            && *self.peek_after(2) == Token::Symbol("=")
    }

    fn variable(&mut self) -> Result<Variable> {
        self.bump();
        let name = self.name("the name of a variable")?;
        self.expect("=")?;
        let value = self.choice(&mut 0)?;
        self.expect(";")?;
        Ok(Variable { name, value })
    }

    /// Reads a chain after its first `if`.
    fn conditional(&mut self) -> Result<Vec<Branch>> {
        let mut branches = Vec::new();
        loop {
            self.expect("(")?;
            let condition = self.condition()?;
            self.expect(")")?;
            branches.push(Branch {
                condition: Some(condition),
                body: self.body()?,
            });
            if !self.eat_word("else") {
                return Ok(branches);
            }
            if !self.eat_word("if") {
                branches.push(Branch {
                    condition: None,
                    body: self.body()?,
                });
                return Ok(branches);
            }
        }
    }

    /// Reads the byte order after `endian`. The words before this were only peeked at:
    /// they are not reserved, so that they can still name schemes and fields.
    fn endian(&mut self) -> Result<Endian> {
        self.bump();
        self.expect("=")?;
        let endian = if self.eat_word("le") {
            Endian::Little
        } else if self.eat_word("be") {
            Endian::Big
        } else {
            return self.expected("`le` or `be`");
        };
        self.expect(";")?;
        Ok(endian)
    }

    fn condition(&mut self) -> Result<Expr> {
        let condition = self.choice(&mut 0)?;
        if matches!(condition, Expr::Binary(..)) {
            return Ok(condition);
        }
        // `if (flag)` means `if (flag != 0)`.
        let zero = Box::new(Expr::Integer(0));
        Ok(Expr::Binary(Box::new(condition), Operator::Ne, zero))
    }

    /// Reads an expression that can use all operators.
    fn choice(&mut self, operators: &mut usize) -> Result<Expr> {
        let condition = self.expression(1, Names::Plain, operators)?;
        if !self.at("?") {
            return Ok(condition);
        }
        self.count_operator(operators)?;
        self.bump();
        let then = self.nested(|p| p.choice(operators))?;
        self.expect(":")?;
        let otherwise = self.nested(|p| p.choice(operators))?;
        Ok(Expr::Choice(Box::new([condition, then, otherwise])))
    }

    /// Checks that an expression may have one more operator.
    fn count_operator(&self, operators: &mut usize) -> Result<()> {
        *operators += 1;
        if *operators > MAX_OPERATORS {
            return Err(Error::syntax(
                self.pos(),
                format!("more than {MAX_OPERATORS} operators in one expression"),
            ));
        }
        Ok(())
    }

    /// Reads a size, an offset or an argument.
    fn calculation(&mut self) -> Result<Expr> {
        self.expression(CALCULATION, Names::Dollar, &mut 0)
    }

    /// `operators` counts the operators of the whole expression.
    fn expression(
        &mut self,
        min_precedence: u8,
        names: Names,
        operators: &mut usize,
    ) -> Result<Expr> {
        let mut left = self.operand(names, operators)?;
        while let Token::Symbol(symbol) = *self.peek() {
            let Some((op, precedence)) = operator(symbol) else {
                break;
            };
            if precedence < min_precedence {
                break;
            }
            self.count_operator(operators)?;
            self.bump();
            let right = self.expression(precedence + 1, names, operators)?;
            left = Expr::Binary(Box::new(left), op, Box::new(right));
        }
        Ok(left)
    }

    fn operand(&mut self, names: Names, operators: &mut usize) -> Result<Expr> {
        if self.eat("(") {
            let inner = self.nested(|p| match names {
                Names::Plain => p.choice(operators),
                Names::Dollar => p.expression(CALCULATION, names, operators),
            })?;
            self.expect(")")?;
            return Ok(inner);
        }
        if self.at_function() {
            return self.function(names, operators);
        }
        match (self.peek(), names) {
            (Token::Integer(_) | Token::Symbol("-"), _) => Ok(Expr::Integer(self.integer()?)),
            (Token::Ident(_), Names::Plain) => {
                let path = self.path("a field or an enum member")?;
                self.element(path, names, operators)
            }
            (_, Names::Plain) => self.expected("a field, an enum member or an integer"),
            (Token::Symbol("$"), Names::Dollar) => {
                self.bump();
                let path = self.path("a field name after `$`")?;
                self.element(path, names, operators)
            }
            (_, Names::Dollar) => self.expected("an integer or a `$` field reference"),
        }
    }

    /// Whether a function follows. Its name is not reserved: nothing else in an expression
    /// is a name before `(`.
    fn at_function(&self) -> bool {
        matches!(self.peek(), Token::Ident(_)) && *self.peek_after(1) == Token::Symbol("(")
    }

    fn function(&mut self, names: Names, operators: &mut usize) -> Result<Expr> {
        let pos = self.pos();
        if self.eat_word("number") {
            return self.number(names, pos);
        }
        if self.eat_word("count") {
            return self.count(names);
        }
        if self.eat_word("previous") {
            return self.previous(names, operators, pos);
        }
        const ALL: [Function; 3] = [Function::Remaining, Function::End, Function::Index];
        let found = ALL.into_iter().find(|f| self.at_word(f.as_str()));
        let Some(function) = found else {
            return self.expected(
                "`remaining()`, `end()`, `index()`, `count()`, `number()` or `previous()`",
            );
        };
        self.bump();
        self.expect("(")?;
        self.expect(")")?;
        Ok(Expr::Function(function, pos))
    }

    /// Reads what follows `count`.
    fn count(&mut self, names: Names) -> Result<Expr> {
        self.expect("(")?;
        if let Names::Dollar = names {
            self.expect("$")?;
        }
        let array = self.path("an array")?;
        self.expect(")")?;
        Ok(Expr::Count(array))
    }

    /// Reads what follows `previous`.
    fn previous(&mut self, names: Names, operators: &mut usize, pos: Pos) -> Result<Expr> {
        self.expect("(")?;
        if let Names::Dollar = names {
            self.eat("$");
        }
        let field = self.path("a field or a calculated variable")?;
        self.expect(",")?;
        let first = self.nested(|p| match names {
            Names::Plain => p.choice(operators),
            Names::Dollar => p.expression(CALCULATION, names, operators),
        })?;
        self.expect(")")?;
        Ok(Expr::Previous(Box::new((field, first)), pos))
    }

    /// Reads what follows `number`.
    fn number(&mut self, names: Names, pos: Pos) -> Result<Expr> {
        self.expect("(")?;
        if let Names::Dollar = names {
            self.eat("$");
        }
        let text = self.path("a string field")?;
        let mut base = 10;
        if self.eat(",") {
            let Token::Integer(value @ 2..=36) = *self.peek() else {
                return self.expected("a base from 2 to 36");
            };
            self.bump();
            base = value as u32;
        }
        self.expect(")")?;
        Ok(Expr::Number(text, base, pos))
    }

    /// Reads what follows a path: the index of an element, and a field of the element.
    fn element(&mut self, array: Path, names: Names, operators: &mut usize) -> Result<Expr> {
        if !self.eat("[") {
            return Ok(Expr::Path(array));
        }
        let index = self.nested(|p| p.expression(CALCULATION, names, operators))?;
        self.expect("]")?;
        let member = if self.eat(".") {
            Some(self.path("a name after `.`")?)
        } else {
            None
        };
        Ok(Expr::Element(Box::new(Element {
            array,
            index,
            member,
        })))
    }

    fn path(&mut self, what: &str) -> Result<Path> {
        let first = self.name(what)?;
        let mut segments = vec![first.text];
        while self.eat(".") {
            segments.push(self.name("a name after `.`")?.text);
        }
        Ok(Path {
            segments,
            pos: first.pos,
        })
    }

    fn field(&mut self) -> Result<Field> {
        let mut offset = None;
        if self.at_word("at") && *self.peek_after(1) == Token::Symbol("(") {
            self.bump();
            self.bump();
            offset = Some(self.calculation()?);
            self.expect(")")?;
        }
        let constant = self.at_word("const")
            && matches!(self.peek_after(1), Token::Ident(_))
            && matches!(self.peek_after(2), Token::Ident(_) | Token::Symbol("<"));
        if constant {
            self.bump();
        }
        let ty = self.field_type()?;
        let name = self.name("a field name")?;
        let default = if self.eat("=") {
            Some(self.value()?)
        } else if constant {
            return self.expected("`=` and the value of the constant");
        } else {
            None
        };
        self.expect(";")?;
        Ok(Field {
            name,
            ty,
            default,
            constant,
            offset,
        })
    }

    fn field_type(&mut self) -> Result<Type> {
        let name = self.name("a field type")?;
        let pos = name.pos;
        let kind = if name.text == "array" {
            self.expect("<")?;
            let element = Box::new(self.nested(Self::field_type)?);
            self.expect(",")?;
            let size = self.size(Self::until_condition)?;
            self.expect(">")?;
            TypeKind::Array { element, size }
        } else if name.text == "sized" && self.eat("<") {
            let inner = Box::new(self.nested(Self::field_type)?);
            self.expect(",")?;
            let size = Size::Expression(self.calculation()?, pos);
            self.expect(">")?;
            TypeKind::Sized { inner, size }
        } else if matches!(name.text.as_str(), "bit" | "sbit" | "rice") && self.eat("<") {
            let size = Size::Expression(self.calculation()?, pos);
            self.expect(">")?;
            match name.text.as_str() {
                "rice" => TypeKind::Rice { size },
                sign => TypeKind::SizedBit {
                    signed: sign == "sbit",
                    size,
                },
            }
        } else if let Some(encoding) = string_encoding(&name.text) {
            self.expect("<")?;
            let size = self.size(Self::until_zero)?;
            self.expect(">")?;
            TypeKind::String { encoding, size }
        } else if let Some(primitive) = primitive_type(&name.text) {
            primitive
        } else {
            let mut arguments = Vec::new();
            if self.eat("(") {
                loop {
                    arguments.push(self.calculation()?);
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect(")")?;
            }
            TypeKind::Named(name.text, arguments)
        };
        Ok(Type { kind, pos })
    }

    /// `until` reads what follows that word.
    fn size(&mut self, until: impl FnOnce(&mut Self) -> Result<Size>) -> Result<Size> {
        let pos = self.pos();
        if self.eat("...") {
            return Ok(Size::Rest);
        }
        if self.eat_word("until") {
            return until(self);
        }
        if !matches!(
            self.peek(),
            Token::Integer(_) | Token::Symbol("$" | "(" | "-")
        ) && !self.at_function()
        {
            return self.expected("a size or a `$` field reference");
        }
        Ok(Size::Expression(self.calculation()?, pos))
    }

    fn until_condition(&mut self) -> Result<Size> {
        self.expect("(")?;
        let condition = self.condition()?;
        self.expect(")")?;
        Ok(Size::Until(condition))
    }

    fn until_zero(&mut self) -> Result<Size> {
        if *self.peek() != Token::Integer(0) {
            return self.expected("`0`");
        }
        self.bump();
        Ok(Size::UntilZero)
    }

    fn value(&mut self) -> Result<Value> {
        let pos = self.pos();
        let negative = self.eat("-");
        let kind = match self.peek().clone() {
            Token::Integer(value) => {
                self.bump();
                ValueKind::Integer(if negative { -value } else { value })
            }
            Token::Float(value) => {
                self.bump();
                ValueKind::Float(if negative { -value } else { value })
            }
            _ if negative => return self.expected("a number"),
            Token::String(text) => {
                self.bump();
                ValueKind::String(text)
            }
            Token::Symbol("{") => ValueKind::Map(self.nested(Self::map)?),
            Token::Symbol("[") => ValueKind::List(self.nested(Self::list)?),
            Token::Ident(word) if word == "true" || word == "false" => {
                self.bump();
                ValueKind::Bool(word == "true")
            }
            Token::Ident(_) => ValueKind::Path(self.path("a value")?),
            _ => return self.expected("a value"),
        };
        Ok(Value { kind, pos })
    }

    fn map(&mut self) -> Result<Vec<(Name, Value)>> {
        self.expect("{")?;
        let mut values = Vec::new();
        while !self.at("}") {
            let name = self.name("a field name")?;
            self.expect("=")?;
            values.push((name, self.value()?));
            if !self.eat(",") {
                break;
            }
        }
        self.expect("}")?;
        Ok(values)
    }

    fn list(&mut self) -> Result<Vec<Value>> {
        self.expect("[")?;
        let mut values = Vec::new();
        while !self.at("]") {
            values.push(self.value()?);
            if !self.eat(",") {
                break;
            }
        }
        self.expect("]")?;
        Ok(values)
    }
}

/// How an expression refers to fields.
#[derive(Clone, Copy)]
enum Names {
    /// `name`, in conditions.
    Plain,
    /// `$name`, in sizes, offsets and arguments.
    Dollar,
}

/// The lowest precedence of the operators that calculate. Those below compare. Unlike in
/// C, `&`, `^` and `|` calculate before anything is compared.
const CALCULATION: u8 = 5;

/// An operator and its precedence; a higher number binds tighter.
fn operator(symbol: &str) -> Option<(Operator, u8)> {
    Some(match symbol {
        "||" => (Operator::Or, 1),
        "&&" => (Operator::And, 2),
        "==" => (Operator::Eq, 3),
        "!=" => (Operator::Ne, 3),
        "<" => (Operator::Lt, 4),
        "<=" => (Operator::Le, 4),
        ">" => (Operator::Gt, 4),
        ">=" => (Operator::Ge, 4),
        "|" => (Operator::BitOr, CALCULATION),
        "^" => (Operator::BitXor, 6),
        "&" => (Operator::BitAnd, 7),
        "<<" => (Operator::Shl, 8),
        ">>" => (Operator::Shr, 8),
        "+" => (Operator::Add, 9),
        "-" => (Operator::Sub, 9),
        "*" => (Operator::Mul, 10),
        "/" => (Operator::Div, 10),
        "%" => (Operator::Rem, 10),
        _ => return None,
    })
}

fn string_encoding(name: &str) -> Option<Encoding> {
    Some(match name {
        "string_utf8" => Encoding::Utf8,
        "string_utf16_le" => Encoding::Utf16Le,
        "string_utf16_be" => Encoding::Utf16Be,
        _ => return None,
    })
}

fn primitive_type(name: &str) -> Option<TypeKind> {
    if name == "unary" {
        return Some(TypeKind::Unary);
    }
    if let Some(bits) = name.strip_prefix("bit") {
        return match bits.parse() {
            Ok(number @ 1..=64) if number.to_string() == bits => {
                Some(TypeKind::Bit { bits: number })
            }
            _ => None,
        };
    }
    if let Some((base, encoding)) = name.rsplit_once('_') {
        let encoding = match encoding {
            "leb128" => Some(VarintEncoding::Leb128),
            "zigzag" => Some(VarintEncoding::ZigZag),
            "vlq" => Some(VarintEncoding::Vlq),
            "sqlite" => Some(VarintEncoding::Sqlite),
            _ => None,
        };
        if let Some(encoding) = encoding {
            let (bits, signed) = integer_bits(base)?;
            let exists = match encoding {
                VarintEncoding::Leb128 => true,
                // This is a way to write the sign.
                VarintEncoding::ZigZag => signed,
                VarintEncoding::Vlq => !signed,
                VarintEncoding::Sqlite => bits == 64,
            };
            return exists.then_some(TypeKind::Varint(VarintType {
                bits,
                signed,
                encoding,
            }));
        }
    }
    let (base, endian) = match name.rsplit_once('_') {
        Some((base, "be")) => (base, Some(Endian::Big)),
        Some((base, "le")) => (base, Some(Endian::Little)),
        Some((base, "dyn")) => (base, Some(Endian::Dynamic)),
        Some(_) => return None,
        None => (name, None),
    };
    // Floats without a suffix are big endian. Integers need one.
    let float = |bits| {
        let endian = endian.unwrap_or(Endian::Big);
        Some(TypeKind::Float { bits, endian })
    };
    match base {
        "float16" => float(16),
        "float32" => float(32),
        "float64" => float(64),
        _ => {
            let (bits, signed) = integer_bits(base)?;
            endian.map(|endian| {
                TypeKind::Integer(IntegerType {
                    bits,
                    signed,
                    endian,
                })
            })
        }
    }
}

/// The bits of a name like `uint16`, and whether the type is signed.
fn integer_bits(name: &str) -> Option<(u8, bool)> {
    Some(match name {
        "int8" => (8, true),
        "int16" => (16, true),
        "int24" => (24, true),
        "int32" => (32, true),
        "int64" => (64, true),
        "uint8" => (8, false),
        "uint16" => (16, false),
        "uint24" => (24, false),
        "uint32" => (32, false),
        "uint64" => (64, false),
        _ => return None,
    })
}
