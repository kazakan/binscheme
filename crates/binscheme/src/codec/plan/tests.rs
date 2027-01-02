use super::*;

/// `solve` finds the value closest to 0 if there is one, for all calculations with two
/// operators and small numbers.
#[test]
fn solve_agrees_with_trying_every_value() {
    const OPERATORS: [Operator; 6] = [
        Operator::Add,
        Operator::Sub,
        Operator::Mul,
        Operator::Div,
        Operator::Shl,
        Operator::Shr,
    ];
    let steps = || {
        let others = (-4..=4).chain([7]);
        others.flat_map(|other| OPERATORS.map(|op| [(op, true, other), (op, false, other)]))
    };
    let steps: Vec<_> = steps().flatten().collect();
    let apply = |inner: Expr, &(op, in_left, other): &(Operator, bool, i128)| {
        let (inner, other) = (Box::new(inner), Box::new(Expr::Constant(other)));
        match in_left {
            true => Expr::Binary(inner, op, other),
            false => Expr::Binary(other, op, inner),
        }
    };
    // Closest to 0 first, and positive before negative.
    let values: Vec<i128> = (0..=400).flat_map(|n| [n, -n]).collect();
    for first in &steps {
        for second in &steps {
            let e = apply(apply(Expr::Slot(0), first), second);
            let results: Vec<_> = values
                .iter()
                .map(|v| e.evaluate(&Scope::of(&[*v])))
                .collect();
            for target in -5..=5 {
                let expected = results.iter().position(|r| *r == Ok(target));
                let found = e.solve(0, target, &Scope::of(&[0]));
                let leads = found.is_some_and(|v| e.evaluate(&Scope::of(&[v])) == Ok(target));
                match expected {
                    // Every value, or none, gives the same.
                    _ if found.is_none() => {
                        let no_effect = |&(op, in_left, other): &(Operator, bool, i128)| match op {
                            Operator::Mul | Operator::Div => other == 0,
                            Operator::Shl | Operator::Shr if in_left => other < 0,
                            Operator::Shl | Operator::Shr => other == 0,
                            _ => false,
                        };
                        assert!(no_effect(first) || no_effect(second), "{e:?} = {target}");
                    }
                    Some(index) => assert_eq!(found, Some(values[index]), "{e:?} = {target}"),
                    // Shifts can need larger values than those.
                    None => assert!(
                        !leads || found.unwrap().abs() > 400,
                        "{e:?} = {target}: {found:?}"
                    ),
                }
            }
        }
    }
}

/// What `fold` leaves gives the same as evaluating everything when the end is known.
#[test]
fn fold_agrees_with_evaluating_later() {
    use Operator::*;
    let leaves = [
        Expr::Function(Function::Remaining),
        Expr::Function(Function::End),
        Expr::Function(Function::Index),
        Expr::Slot(0),
        Expr::Constant(0),
        Expr::Element(0, Box::new(Expr::Function(Function::Index))),
    ];
    let binary = |left: &Expr, op, right: &Expr| {
        Expr::Binary(Box::new(left.clone()), op, Box::new(right.clone()))
    };
    let operators = [Or, And, Eq, Gt, BitAnd, Shr, Sub, Mul, Div, Rem];
    let mut expressions = Vec::new();
    for left in &leaves {
        for op in operators {
            expressions.extend(leaves.iter().map(|right| binary(left, op, right)));
        }
    }
    let inner = expressions.clone();
    for op in operators {
        for leaf in &leaves {
            expressions.extend(inner.iter().map(|e| binary(e, op, leaf)));
            expressions.extend(inner.iter().map(|e| binary(leaf, op, e)));
        }
    }
    for condition in &leaves {
        let choice = |e: &Expr| Box::new([condition.clone(), e.clone(), leaves[0].clone()]);
        expressions.extend(inner.iter().map(|e| Expr::Choice(choice(e))));
        let other = |e: &Expr| Box::new([e.clone(), condition.clone(), leaves[1].clone()]);
        expressions.extend(inner.iter().map(|e| Expr::Choice(other(e))));
    }
    struct At(i128);
    impl Extent for At {
        fn remaining(&self) -> i128 {
            self.0 - 2
        }
        fn end(&self) -> i128 {
            self.0
        }
    }
    let position = Expr::Constant(2);
    for e in expressions {
        for (slot, index) in [(0, 0), (1, 0), (1, 1), (1, 2)] {
            let arrays = Arrays {
                lists: vec![List::new(vec![3, 0])],
                index,
                ..Arrays::default()
            };
            let slots = [slot];
            let scope = Scope {
                arrays: &arrays,
                ..Scope::of(&slots)
            };
            let folded = e.fold(&scope, &position);
            for end in 2..6 {
                let scope = Scope {
                    extent: &At(end),
                    ..scope
                };
                let later = folded.evaluate(&Scope::of(&[end]));
                assert_eq!(later, e.evaluate(&scope), "{e:?}, {folded:?}");
            }
        }
    }
}

/// Every operation here has two ranges or cannot be undone, so that trying everything would
/// never end.
#[test]
fn solve_ends_for_deep_calculations() {
    let around = |e, op, other, in_left| {
        let (e, other) = (Box::new(e), Box::new(Expr::Constant(other)));
        match in_left {
            true => Expr::Binary(e, op, other),
            false => Expr::Binary(other, op, e),
        }
    };
    let sum = |mut e, op, other, in_left| {
        for _ in 0..200 {
            e = around(e, op, other, in_left);
            e = around(e, Operator::Add, 1, true);
        }
        e
    };
    let solve = |e: Expr, target| e.solve(0, target, &Scope::of(&[0]));
    let rem = || around(Expr::Slot(0), Operator::Rem, 3, true);
    assert_eq!(solve(sum(rem(), Operator::Add, 1, true), 403), None);
    assert_eq!(solve(sum(rem(), Operator::Div, 90, false), 3), None);
    for target in -3..3 {
        let _ = solve(sum(Expr::Slot(0), Operator::Div, 90, false), target);
    }
    let all = sum(Expr::Slot(0), Operator::Add, 1, true);
    assert_eq!(solve(all, 403), Some(3));
}
