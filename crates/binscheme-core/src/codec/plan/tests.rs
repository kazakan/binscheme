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
            let results: Vec<_> = values.iter().map(|v| e.evaluate(&[*v])).collect();
            for target in -5..=5 {
                let expected = results.iter().position(|r| *r == Ok(target));
                let found = e.solve(0, target, &[0]);
                let leads = found.is_some_and(|v| e.evaluate(&[v]) == Ok(target));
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
