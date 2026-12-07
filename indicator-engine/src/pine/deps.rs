//! Which globals expressions and statements read and write: used to find the
//! statements a `request.security` expression depends on, so its context
//! re-runs just those on the other time frame's bars (as Pine does).

use super::ir::*;
use std::collections::BTreeSet;

pub fn walk_ex(ex: &Ex, f: &mut dyn FnMut(&Ex)) {
    f(ex);
    let mut each = |e: &Ex| walk_ex(e, f);
    match ex {
        Ex::Const(_)
        | Ex::Bar(_)
        | Ex::Builtin(_)
        | Ex::Global(_)
        | Ex::Local(_)
        | Ex::Input(_)
        | Ex::Source(_) => {}
        Ex::BarHist(_, e)
        | Ex::GlobalHist(_, e)
        | Ex::LocalHist(_, e)
        | Ex::SourceHist(_, e)
        | Ex::Unary(_, e)
        | Ex::Field(e, _)
        | Ex::TfFromSeconds(e) => each(e),
        Ex::ExprHist { expr, offset, .. } => {
            each(expr);
            each(offset);
        }
        Ex::Binary(_, a, b, _) => {
            each(a);
            each(b);
        }
        Ex::Ternary(a, b, c) => {
            each(a);
            each(b);
            each(c);
        }
        Ex::Call { args, .. } | Ex::Tuple(args) => args.iter().for_each(each),
        Ex::Native { args, .. } | Ex::NewStruct { args, .. } | Ex::Strategy { args, .. } => {
            args.iter().flatten().for_each(each)
        }
        Ex::StrategyVar(_) => {}
        Ex::Obj {
            args, point_args, ..
        } => {
            args.iter().flatten().for_each(&mut each);
            if let Some(point_args) = point_args {
                point_args.iter().flatten().for_each(each);
            }
        }
        Ex::Method { recv, args, .. } => {
            each(recv);
            args.iter().for_each(each);
        }
        Ex::TfSeconds(e) => {
            if let Some(e) = e {
                each(e);
            }
        }
        Ex::Security { sym, tf, .. } => {
            each(sym);
            each(tf);
        }
        Ex::If {
            cond,
            then,
            otherwise,
        } => {
            each(cond);
            walk_body(then, f);
            if let Some(otherwise) = otherwise {
                walk_body(otherwise, f);
            }
        }
        Ex::Switch { subject, cases } => {
            if let Some(subject) = subject {
                walk_ex(subject, f);
            }
            for (value, body) in cases {
                if let Some(value) = value {
                    walk_ex(value, f);
                }
                walk_body(body, f);
            }
        }
        Ex::For {
            from,
            to,
            step,
            body,
            ..
        } => {
            walk_ex(from, f);
            walk_ex(to, f);
            if let Some(step) = step {
                walk_ex(step, f);
            }
            walk_body(body, f);
        }
        Ex::ForIn { iterable, body, .. } => {
            walk_ex(iterable, f);
            walk_body(body, f);
        }
        Ex::While { cond, body } => {
            walk_ex(cond, f);
            walk_body(body, f);
        }
    }
}

pub fn walk_body(body: &Body, f: &mut dyn FnMut(&Ex)) {
    for st in &body.stmts {
        walk_st(st, f);
    }
}

pub fn walk_st(st: &St, f: &mut dyn FnMut(&Ex)) {
    match st {
        St::Decl { value, .. }
        | St::VarDecl { value, .. }
        | St::TupleDecl { value, .. }
        | St::Assign { value, .. }
        | St::Expr(value) => walk_ex(value, f),
        St::AssignField { obj, value, .. } => {
            walk_ex(obj, f);
            walk_ex(value, f);
        }
        St::Plot { value, color, .. } => {
            walk_ex(value, f);
            if let Some(color) = color {
                walk_ex(color, f);
            }
        }
        St::Background { color, .. } => walk_ex(color, f),
        St::Alert { cond, message, .. } => {
            if let Some(cond) = cond {
                walk_ex(cond, f);
            }
            walk_ex(message, f);
        }
        St::Shape { series, color, .. } => {
            walk_ex(series, f);
            if let Some(color) = color {
                walk_ex(color, f);
            }
        }
        St::Break | St::Continue => {}
    }
}

/// Globals written by a statement (including inside its blocks).
pub fn writes(st: &St, out: &mut BTreeSet<Slot>) {
    let target = |t: &Target, out: &mut BTreeSet<Slot>| {
        if let Target::Global(slot) = t {
            out.insert(*slot);
        }
    };
    match st {
        St::Decl { target: t, .. }
        | St::VarDecl { target: t, .. }
        | St::Assign { target: t, .. } => target(t, out),
        St::TupleDecl { targets, .. } => targets.iter().for_each(|t| target(t, out)),
        // an object field written through a global changes that global's object
        St::AssignField { obj, .. } => walk_ex(obj, &mut |e| {
            if let Ex::Global(slot) | Ex::GlobalHist(slot, _) = e {
                out.insert(*slot);
            }
        }),
        _ => {}
    }
    let mut nested = BTreeSet::new();
    walk_st(st, &mut |e| match e {
        Ex::If {
            then, otherwise, ..
        } => {
            for s in then
                .stmts
                .iter()
                .chain(otherwise.iter().flat_map(|b| b.stmts.iter()))
            {
                writes(s, &mut nested);
            }
        }
        Ex::Switch { cases, .. } => {
            for (_, body) in cases {
                for s in &body.stmts {
                    writes(s, &mut nested);
                }
            }
        }
        Ex::For { var, body, .. } => {
            target(var, &mut nested);
            for s in &body.stmts {
                writes(s, &mut nested);
            }
        }
        Ex::ForIn {
            index, item, body, ..
        } => {
            if let Some(index) = index {
                target(index, &mut nested);
            }
            target(item, &mut nested);
            for s in &body.stmts {
                writes(s, &mut nested);
            }
        }
        Ex::While { body, .. } => {
            for s in &body.stmts {
                writes(s, &mut nested);
            }
        }
        // a method call on a global object (arr.push) changes it
        Ex::Method { recv, .. } => {
            if let Ex::Global(slot) = recv.as_ref() {
                nested.insert(*slot);
            }
        }
        Ex::Obj { args, .. } => {
            if let Some(Some(Ex::Global(slot))) = args.first() {
                nested.insert(*slot);
            }
        }
        _ => {}
    });
    out.extend(nested);
}

/// Globals read by an expression tree, and the user functions it calls.
pub fn reads_ex(ex: &Ex, globals: &mut BTreeSet<Slot>, funcs: &mut BTreeSet<u32>) {
    walk_ex(ex, &mut |e| match e {
        Ex::Global(slot) | Ex::GlobalHist(slot, _) => {
            globals.insert(*slot);
        }
        Ex::Call { func, .. } => {
            funcs.insert(*func);
        }
        Ex::Method { targets, .. } => {
            for t in targets {
                if let MethodCall::User { func, .. } = t.call {
                    funcs.insert(func);
                }
            }
        }
        _ => {}
    });
}

pub fn reads_st(st: &St, globals: &mut BTreeSet<Slot>, funcs: &mut BTreeSet<u32>) {
    walk_st(st, &mut |e| match e {
        Ex::Global(slot) | Ex::GlobalHist(slot, _) => {
            globals.insert(*slot);
        }
        Ex::Call { func, .. } => {
            funcs.insert(*func);
        }
        Ex::Method { targets, .. } => {
            for t in targets {
                if let MethodCall::User { func, .. } = t.call {
                    funcs.insert(func);
                }
            }
        }
        _ => {}
    });
}

/// Globals each function reads, through the functions it calls.
pub fn function_reads(funcs: &[Func]) -> Vec<BTreeSet<Slot>> {
    let mut direct: Vec<(BTreeSet<Slot>, BTreeSet<u32>)> = funcs
        .iter()
        .map(|f| {
            let (mut g, mut c) = (BTreeSet::new(), BTreeSet::new());
            for st in &f.body.stmts {
                reads_st(st, &mut g, &mut c);
            }
            for default in f.defaults.iter().flatten() {
                reads_ex(default, &mut g, &mut c);
            }
            (g, c)
        })
        .collect();
    loop {
        let mut changed = false;
        for i in 0..direct.len() {
            let callees: Vec<u32> = direct[i].1.iter().copied().collect();
            for callee in callees {
                let extra: Vec<Slot> = direct[callee as usize].0.iter().copied().collect();
                for slot in extra {
                    changed |= direct[i].0.insert(slot);
                }
            }
        }
        if !changed {
            break;
        }
    }
    direct.into_iter().map(|(g, _)| g).collect()
}

/// Top-level statements (indices below `before`) an expression needs.
pub fn slice(top: &[St], before: usize, expr: &Ex, func_reads: &[BTreeSet<Slot>]) -> Vec<u32> {
    let mut needed = BTreeSet::new();
    let mut called = BTreeSet::new();
    reads_ex(expr, &mut needed, &mut called);
    for func in &called {
        needed.extend(func_reads[*func as usize].iter().copied());
    }
    let mut chosen = Vec::new();
    for index in (0..before.min(top.len())).rev() {
        let mut defined = BTreeSet::new();
        writes(&top[index], &mut defined);
        if defined.is_disjoint(&needed) {
            continue;
        }
        chosen.push(index as u32);
        let (mut g, mut c) = (BTreeSet::new(), BTreeSet::new());
        reads_st(&top[index], &mut g, &mut c);
        needed.extend(g);
        for func in c {
            needed.extend(func_reads[func as usize].iter().copied());
        }
    }
    chosen.reverse();
    chosen
}

/// True when an expression reads a function's own locals (not allowed in request.security here).
pub fn uses_locals(ex: &Ex) -> bool {
    let mut found = false;
    walk_ex(ex, &mut |e| {
        if matches!(e, Ex::Local(_) | Ex::LocalHist(..)) {
            found = true;
        }
    });
    found
}
