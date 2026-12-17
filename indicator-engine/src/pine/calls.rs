//! Implementations of the object functions in [`objects::F`].

use super::drawings::{
    BoxObj, CellObj, DrawState, LabelObj, LineObj, LinefillObj, PolylineObj, TableObj, align_of,
    anchor_of, extend_of, is_live, label_style, line_style, position_of, text_size,
};
use super::objects::{F, Heap, Obj, POINT_TYPE};
use super::value::{V, format_number};
use crate::frame::DrawAlign;

pub struct Env<'a> {
    pub heap: &'a mut Heap,
    pub draw: &'a mut DrawState,
    pub bar_index: i64,
    pub time: i64,
}

type R = Result<V, String>;

const BLUE: u32 = 0xff21_96f3;

fn arg(args: &[Option<V>], index: usize) -> V {
    args.get(index).cloned().flatten().unwrap_or(V::Na)
}

fn given(args: &[Option<V>], index: usize) -> bool {
    args.get(index).is_some_and(Option::is_some)
}

fn num(args: &[Option<V>], index: usize) -> f64 {
    arg(args, index).f()
}

fn int(args: &[Option<V>], index: usize) -> Option<i64> {
    let value = num(args, index);
    value.is_finite().then_some(value as i64)
}

fn string(args: &[Option<V>], index: usize) -> Option<String> {
    arg(args, index).as_str().map(str::to_owned)
}

/// A colour argument: `None` when absent (use the default), `Some(None)` for `na`.
fn color(args: &[Option<V>], index: usize) -> Option<Option<u32>> {
    match args.get(index) {
        Some(Some(V::Color(c))) => Some(Some(*c)),
        Some(Some(_)) => Some(None),
        _ => None,
    }
}

fn ref_id(value: &V) -> Option<u32> {
    match value {
        V::Ref(id) => Some(*id),
        _ => None,
    }
}

fn array_of(heap: &Heap, value: &V) -> Result<Vec<V>, String> {
    match value {
        V::Ref(id) => match heap.get(*id) {
            Some(Obj::Array(items)) => Ok(items.clone()),
            _ => Err("expected an array".to_owned()),
        },
        V::Na => Err("the array is na (was it created with array.new?)".to_owned()),
        other => Err(format!("expected an array, got {}", other.type_name())),
    }
}

fn with_array<T>(
    heap: &mut Heap,
    value: &V,
    f: impl FnOnce(&mut Vec<V>) -> Result<T, String>,
) -> Result<T, String> {
    let Some(id) = ref_id(value) else {
        return Err("the array is na (was it created with array.new?)".to_owned());
    };
    match heap.get_mut(id) {
        Some(Obj::Array(items)) => f(items),
        _ => Err("expected an array".to_owned()),
    }
}

fn read_array<T>(
    heap: &Heap,
    value: &V,
    f: impl FnOnce(&[V]) -> Result<T, String>,
) -> Result<T, String> {
    let Some(id) = ref_id(value) else {
        return Err("the array is na (was it created with array.new?)".to_owned());
    };
    match heap.get(id) {
        Some(Obj::Array(items)) => f(items),
        _ => Err("expected an array".to_owned()),
    }
}

fn index_in(len: usize, index: i64, allow_end: bool) -> Result<usize, String> {
    let resolved = if index < 0 { len as i64 + index } else { index };
    let limit = if allow_end {
        len as i64
    } else {
        len as i64 - 1
    };
    if resolved < 0 || resolved > limit {
        return Err(format!(
            "index {index} is out of bounds (array size is {len})"
        ));
    }
    Ok(resolved as usize)
}

fn numbers(items: &[V]) -> Vec<f64> {
    items.iter().map(V::f).filter(|v| v.is_finite()).collect()
}

fn equal(a: &V, b: &V) -> bool {
    super::runtime::values_equal(a, b) || (a.is_na() && b.is_na())
}

fn numeric_result(value: f64, ints: bool) -> V {
    if ints && value.is_finite() && value.fract() == 0.0 {
        V::Int(value as i64)
    } else {
        V::float(value)
    }
}

fn all_ints(items: &[V]) -> bool {
    items.iter().all(|v| matches!(v, V::Int(_)))
}

fn point_fields(heap: &Heap, value: &V) -> Option<(f64, f64, f64)> {
    match value {
        V::Ref(id) => match heap.get(*id) {
            Some(Obj::Struct {
                ty: POINT_TYPE,
                fields,
            }) => Some((fields[0].f(), fields[1].f(), fields[2].f())),
            _ => None,
        },
        _ => None,
    }
}

/// x of a chart.point for the given xloc (time or bar index).
fn point_x(heap: &Heap, value: &V, xtime: bool) -> Option<(i64, f64)> {
    let (time, index, price) = point_fields(heap, value)?;
    let x = if xtime { time } else { index };
    x.is_finite().then_some((x as i64, price))
}

fn xloc_time(args: &[Option<V>], index: usize) -> bool {
    string(args, index).as_deref() == Some("xloc.bar_time")
}

fn mono(args: &[Option<V>], index: usize) -> bool {
    string(args, index).as_deref() == Some("font.family_monospace")
}

fn sorted(mut values: Vec<f64>, descending: bool) -> Vec<f64> {
    values.sort_by(|a, b| {
        if descending {
            b.total_cmp(a)
        } else {
            a.total_cmp(b)
        }
    });
    values
}

fn descending(args: &[Option<V>], index: usize) -> bool {
    string(args, index).as_deref() == Some("order.descending")
}

fn compare(a: &V, b: &V) -> std::cmp::Ordering {
    match (a, b) {
        (V::Str(x), V::Str(y)) => x.cmp(y),
        _ => a.f().total_cmp(&b.f()),
    }
}

pub fn call(env: &mut Env, f: F, args: &[Option<V>], points: bool) -> R {
    let heap = &mut *env.heap;
    let a0 = arg(args, 0);
    Ok(match f {
        F::ArrayNew => {
            let size = int(args, 0).unwrap_or(0).max(0) as usize;
            if size > 100_000 {
                return Err(format!("array size {size} is larger than 100,000"));
            }
            heap.alloc(Obj::Array(vec![arg(args, 1); size]))
        }
        F::ArrayFrom => heap.alloc(Obj::Array(
            args.iter().map(|v| v.clone().unwrap_or(V::Na)).collect(),
        )),
        F::ArrayPush => {
            let value = arg(args, 1);
            with_array(heap, &a0, |items| {
                if items.len() >= 100_000 {
                    return Err("arrays are limited to 100,000 elements".to_owned());
                }
                items.push(value);
                Ok(())
            })?;
            V::Na
        }
        F::ArrayPop => with_array(heap, &a0, |items| {
            items
                .pop()
                .ok_or_else(|| "array.pop on an empty array".to_owned())
        })?,
        F::ArrayShift => with_array(heap, &a0, |items| {
            if items.is_empty() {
                Err("array.shift on an empty array".to_owned())
            } else {
                Ok(items.remove(0))
            }
        })?,
        F::ArrayUnshift => {
            let value = arg(args, 1);
            with_array(heap, &a0, |items| {
                items.insert(0, value);
                Ok(())
            })?;
            V::Na
        }
        F::ArrayInsert => {
            let index = int(args, 1).unwrap_or(0);
            let value = arg(args, 2);
            with_array(heap, &a0, |items| {
                let at = index_in(items.len(), index, true)?;
                items.insert(at, value);
                Ok(())
            })?;
            V::Na
        }
        F::ArrayRemove => {
            let index = int(args, 1).unwrap_or(0);
            with_array(heap, &a0, |items| {
                let at = index_in(items.len(), index, false)?;
                Ok(items.remove(at))
            })?
        }
        F::ArrayGet => {
            let Some(index) = int(args, 1) else {
                return Err("array.get index is na".to_owned());
            };
            read_array(heap, &a0, |items| {
                Ok(items[index_in(items.len(), index, false)?].clone())
            })?
        }
        F::ArraySet => {
            let Some(index) = int(args, 1) else {
                return Err("array.set index is na".to_owned());
            };
            let value = arg(args, 2);
            with_array(heap, &a0, |items| {
                let at = index_in(items.len(), index, false)?;
                items[at] = value;
                Ok(())
            })?;
            V::Na
        }
        F::ArraySize => {
            if a0.is_na() {
                return Ok(V::Na);
            }
            read_array(heap, &a0, |items| Ok(V::Int(items.len() as i64)))?
        }
        F::ArrayClear => {
            with_array(heap, &a0, |items| {
                items.clear();
                Ok(())
            })?;
            V::Na
        }
        F::ArrayFill => {
            let value = arg(args, 1);
            let from = int(args, 2).unwrap_or(0);
            let to = int(args, 3);
            with_array(heap, &a0, |items| {
                let len = items.len() as i64;
                let from = from.clamp(0, len) as usize;
                let to = to.unwrap_or(len).clamp(0, len) as usize;
                for item in items.iter_mut().take(to).skip(from) {
                    *item = value.clone();
                }
                Ok(())
            })?;
            V::Na
        }
        F::ArrayIncludes | F::ArrayIndexOf | F::ArrayLastIndexOf => {
            let needle = arg(args, 1);
            read_array(heap, &a0, |items| {
                Ok(match f {
                    F::ArrayIncludes => V::Bool(items.iter().any(|v| equal(v, &needle))),
                    F::ArrayIndexOf => V::Int(
                        items
                            .iter()
                            .position(|v| equal(v, &needle))
                            .map_or(-1, |i| i as i64),
                    ),
                    _ => V::Int(
                        items
                            .iter()
                            .rposition(|v| equal(v, &needle))
                            .map_or(-1, |i| i as i64),
                    ),
                })
            })?
        }
        F::ArraySlice => {
            let items = array_of(heap, &a0)?;
            let len = items.len() as i64;
            let from = int(args, 1).unwrap_or(0);
            let to = int(args, 2).unwrap_or(len);
            if from < 0 || to > len || from > to {
                return Err(format!(
                    "array.slice({from}, {to}) is out of bounds (array size is {len})"
                ));
            }
            heap.alloc(Obj::Array(items[from as usize..to as usize].to_vec()))
        }
        F::ArrayConcat => {
            let extra = array_of(heap, &arg(args, 1))?;
            with_array(heap, &a0, |items| {
                items.extend(extra);
                Ok(())
            })?;
            a0
        }
        F::ArrayCopy => {
            let items = array_of(heap, &a0)?;
            heap.alloc(Obj::Array(items))
        }
        F::ArrayReverse => {
            with_array(heap, &a0, |items| {
                items.reverse();
                Ok(())
            })?;
            V::Na
        }
        F::ArraySort => {
            let desc = descending(args, 1);
            with_array(heap, &a0, |items| {
                items.sort_by(|a, b| if desc { compare(b, a) } else { compare(a, b) });
                Ok(())
            })?;
            V::Na
        }
        F::ArraySortIndices => {
            let desc = descending(args, 1);
            let items = array_of(heap, &a0)?;
            let mut order: Vec<usize> = (0..items.len()).collect();
            order.sort_by(|&a, &b| {
                if desc {
                    compare(&items[b], &items[a])
                } else {
                    compare(&items[a], &items[b])
                }
            });
            heap.alloc(Obj::Array(
                order.into_iter().map(|i| V::Int(i as i64)).collect(),
            ))
        }
        F::ArrayMax | F::ArrayMin => {
            let nth = int(args, 1).unwrap_or(0).max(0) as usize;
            read_array(heap, &a0, |items| {
                let ints = all_ints(items);
                let values = sorted(numbers(items), f == F::ArrayMax);
                Ok(values.get(nth).map_or(V::Na, |v| numeric_result(*v, ints)))
            })?
        }
        F::ArraySum
        | F::ArrayAvg
        | F::ArrayRange
        | F::ArrayMedian
        | F::ArrayMode
        | F::ArrayStdev
        | F::ArrayVariance => {
            let biased = !given(args, 1) || arg(args, 1).truthy();
            read_array(heap, &a0, |items| {
                let ints = all_ints(items);
                if items.iter().any(V::is_na) && f == F::ArraySum {
                    return Ok(V::Na);
                }
                let values = numbers(items);
                if values.is_empty() {
                    return Ok(if f == F::ArraySum {
                        V::Float(0.0)
                    } else {
                        V::Na
                    });
                }
                let n = values.len() as f64;
                let sum: f64 = values.iter().sum();
                let mean = sum / n;
                Ok(match f {
                    F::ArraySum => numeric_result(sum, ints),
                    F::ArrayAvg => V::float(mean),
                    F::ArrayRange => {
                        let s = sorted(values, false);
                        numeric_result(s[s.len() - 1] - s[0], ints)
                    }
                    F::ArrayMedian => {
                        let s = sorted(values, false);
                        let mid = s.len() / 2;
                        V::float(if s.len().is_multiple_of(2) {
                            (s[mid - 1] + s[mid]) / 2.0
                        } else {
                            s[mid]
                        })
                    }
                    F::ArrayMode => {
                        let s = sorted(values, false);
                        let (mut best, mut best_count, mut i) = (s[0], 0, 0);
                        while i < s.len() {
                            let mut j = i;
                            while j < s.len() && s[j] == s[i] {
                                j += 1;
                            }
                            if j - i > best_count {
                                best_count = j - i;
                                best = s[i];
                            }
                            i = j;
                        }
                        numeric_result(best, ints)
                    }
                    _ => {
                        let squares: f64 = values.iter().map(|v| (v - mean) * (v - mean)).sum();
                        let divisor = if biased { n } else { n - 1.0 };
                        let variance = squares / divisor;
                        V::float(if f == F::ArrayStdev {
                            variance.sqrt()
                        } else {
                            variance
                        })
                    }
                })
            })?
        }
        F::ArrayFirst | F::ArrayLast => read_array(heap, &a0, |items| {
            let item = if f == F::ArrayFirst {
                items.first()
            } else {
                items.last()
            };
            item.cloned().ok_or_else(|| "the array is empty".to_owned())
        })?,
        F::ArrayJoin => {
            let separator = string(args, 1).unwrap_or_default();
            read_array(heap, &a0, |items| {
                Ok(V::str(
                    &items
                        .iter()
                        .map(to_text)
                        .collect::<Vec<_>>()
                        .join(&separator),
                ))
            })?
        }
        F::ArrayEvery => read_array(heap, &a0, |items| Ok(V::Bool(items.iter().all(V::truthy))))?,
        F::ArraySome => read_array(heap, &a0, |items| Ok(V::Bool(items.iter().any(V::truthy))))?,
        F::ArrayAbs => {
            let items = array_of(heap, &a0)?;
            heap.alloc(Obj::Array(
                items
                    .iter()
                    .map(|v| match v {
                        V::Int(i) => V::Int(i.abs()),
                        other => V::float(other.f().abs()),
                    })
                    .collect(),
            ))
        }
        F::ArrayBinarySearch => {
            let needle = num(args, 1);
            read_array(heap, &a0, |items| {
                Ok(V::Int(
                    items
                        .binary_search_by(|v| v.f().total_cmp(&needle))
                        .map_or(-1, |i| i as i64),
                ))
            })?
        }
        F::ArrayPercentileNearestRank => {
            let p = num(args, 1);
            read_array(heap, &a0, |items| {
                let s = sorted(numbers(items), false);
                if s.is_empty() {
                    return Ok(V::Na);
                }
                let rank = ((p / 100.0) * s.len() as f64).ceil().max(1.0) as usize;
                Ok(V::float(s[rank.min(s.len()) - 1]))
            })?
        }
        F::ArrayPercentRank => {
            let index = int(args, 1).unwrap_or(0);
            read_array(heap, &a0, |items| {
                let at = index_in(items.len(), index, false)?;
                let target = items[at].f();
                let count = items
                    .iter()
                    .filter(|v| v.f() <= target)
                    .count()
                    .saturating_sub(1);
                Ok(V::float(
                    count as f64 / (items.len().max(2) - 1) as f64 * 100.0,
                ))
            })?
        }
        F::ArrayStandardize => {
            let items = array_of(heap, &a0)?;
            let values = numbers(&items);
            let n = values.len() as f64;
            let mean = values.iter().sum::<f64>() / n;
            let sd = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
            heap.alloc(Obj::Array(
                items
                    .iter()
                    .map(|v| V::float((v.f() - mean) / sd))
                    .collect(),
            ))
        }
        F::ArrayCovariance => {
            let a = numbers(&array_of(heap, &a0)?);
            let b = numbers(&array_of(heap, &arg(args, 1))?);
            let biased = !given(args, 2) || arg(args, 2).truthy();
            let n = a.len().min(b.len()) as f64;
            let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
            let cov: f64 = a.iter().zip(&b).map(|(x, y)| (x - ma) * (y - mb)).sum();
            V::float(cov / if biased { n } else { n - 1.0 })
        }
        F::MatrixNew => {
            let rows = int(args, 0).unwrap_or(0).max(0) as usize;
            let cols = int(args, 1).unwrap_or(0).max(0) as usize;
            if rows * cols > 100_000 {
                return Err("matrices are limited to 100,000 elements".to_owned());
            }
            heap.alloc(Obj::Matrix {
                rows,
                cols,
                data: vec![arg(args, 2); rows * cols],
            })
        }
        F::MatrixGet | F::MatrixSet => {
            let (row, col) = (int(args, 1).unwrap_or(-1), int(args, 2).unwrap_or(-1));
            let value = arg(args, 3);
            let Some(id) = ref_id(&a0) else {
                return Err("the matrix is na".to_owned());
            };
            let Some(Obj::Matrix { rows, cols, data }) = heap.get_mut(id) else {
                return Err("expected a matrix".to_owned());
            };
            if row < 0 || col < 0 || row as usize >= *rows || col as usize >= *cols {
                return Err(format!(
                    "matrix index ({row}, {col}) is out of bounds ({rows} x {cols})"
                ));
            }
            let at = row as usize * *cols + col as usize;
            if f == F::MatrixSet {
                data[at] = value;
                V::Na
            } else {
                data[at].clone()
            }
        }
        F::MatrixRows | F::MatrixColumns | F::MatrixElementsCount => {
            match ref_id(&a0).and_then(|id| heap.get(id)) {
                Some(Obj::Matrix { rows, cols, .. }) => V::Int(match f {
                    F::MatrixRows => *rows,
                    F::MatrixColumns => *cols,
                    _ => rows * cols,
                } as i64),
                _ => V::Na,
            }
        }
        F::MatrixFill => {
            let value = arg(args, 1);
            let Some(id) = ref_id(&a0) else {
                return Err("the matrix is na".to_owned());
            };
            if let Some(Obj::Matrix { rows, cols, data }) = heap.get_mut(id) {
                let r0 = int(args, 2).unwrap_or(0).max(0) as usize;
                let r1 = int(args, 3).map_or(*rows, |v| v.max(0) as usize).min(*rows);
                let c0 = int(args, 4).unwrap_or(0).max(0) as usize;
                let c1 = int(args, 5).map_or(*cols, |v| v.max(0) as usize).min(*cols);
                for r in r0..r1 {
                    for c in c0..c1 {
                        data[r * *cols + c] = value.clone();
                    }
                }
            }
            V::Na
        }
        F::MatrixCopy => match ref_id(&a0).and_then(|id| heap.get(id)).cloned() {
            Some(obj @ Obj::Matrix { .. }) => heap.alloc(obj),
            _ => V::Na,
        },
        F::MatrixRow | F::MatrixCol => {
            let at = int(args, 1).unwrap_or(0).max(0) as usize;
            match ref_id(&a0).and_then(|id| heap.get(id)) {
                Some(Obj::Matrix { rows, cols, data }) => {
                    let items: Vec<V> = if f == F::MatrixRow {
                        (0..*cols)
                            .map(|c| data.get(at * cols + c).cloned().unwrap_or(V::Na))
                            .collect()
                    } else {
                        (0..*rows)
                            .map(|r| data.get(r * cols + at).cloned().unwrap_or(V::Na))
                            .collect()
                    };
                    heap.alloc(Obj::Array(items))
                }
                _ => V::Na,
            }
        }
        F::MatrixAddRow | F::MatrixAddCol | F::MatrixRemoveRow | F::MatrixRemoveCol => {
            let extra = if given(args, 2) {
                array_of(heap, &arg(args, 2))?
            } else {
                Vec::new()
            };
            let Some(id) = ref_id(&a0) else {
                return Err("the matrix is na".to_owned());
            };
            let Some(Obj::Matrix { rows, cols, data }) = heap.get_mut(id) else {
                return Err("expected a matrix".to_owned());
            };
            let mut grid: Vec<Vec<V>> = (0..*rows)
                .map(|r| data[r * *cols..(r + 1) * *cols].to_vec())
                .collect();
            match f {
                F::MatrixAddRow => {
                    let at = int(args, 1)
                        .map_or(grid.len(), |v| v.max(0) as usize)
                        .min(grid.len());
                    let mut row = extra;
                    let width = if *cols == 0 { row.len() } else { *cols };
                    row.resize(width, V::Na);
                    *cols = width;
                    grid.insert(at, row);
                }
                F::MatrixAddCol => {
                    let at = int(args, 1).map_or(*cols, |v| v.max(0) as usize).min(*cols);
                    if grid.is_empty() {
                        grid = extra.iter().map(|_| Vec::new()).collect();
                    }
                    for (r, row) in grid.iter_mut().enumerate() {
                        row.insert(at, extra.get(r).cloned().unwrap_or(V::Na));
                    }
                    *cols += 1;
                }
                F::MatrixRemoveRow => {
                    let at =
                        int(args, 1).map_or(grid.len().saturating_sub(1), |v| v.max(0) as usize);
                    if at < grid.len() {
                        grid.remove(at);
                    }
                }
                _ => {
                    let at = int(args, 1).map_or(cols.saturating_sub(1), |v| v.max(0) as usize);
                    if at < *cols {
                        for row in &mut grid {
                            row.remove(at);
                        }
                        *cols -= 1;
                    }
                }
            }
            *rows = grid.len();
            *data = grid.into_iter().flatten().collect();
            V::Na
        }
        F::MatrixSum | F::MatrixMax | F::MatrixMin | F::MatrixAvg => {
            match ref_id(&a0).and_then(|id| heap.get(id)) {
                Some(Obj::Matrix { data, .. }) => {
                    let values = numbers(data);
                    if values.is_empty() {
                        return Ok(V::Na);
                    }
                    V::float(match f {
                        F::MatrixSum => values.iter().sum(),
                        F::MatrixMax => values.iter().copied().fold(f64::MIN, f64::max),
                        F::MatrixMin => values.iter().copied().fold(f64::MAX, f64::min),
                        _ => values.iter().sum::<f64>() / values.len() as f64,
                    })
                }
                _ => V::Na,
            }
        }
        F::MapNew => heap.alloc(Obj::Map(Default::default())),
        F::MapPut | F::MapGet | F::MapContains | F::MapRemove | F::MapSize | F::MapClear => {
            let key = arg(args, 1);
            let value = arg(args, 2);
            let Some(id) = ref_id(&a0) else {
                return Err("the map is na".to_owned());
            };
            let Some(Obj::Map(map)) = heap.get_mut(id) else {
                return Err("expected a map".to_owned());
            };
            match f {
                F::MapPut => map.put(key, value),
                F::MapGet => map.get(&key),
                F::MapContains => V::Bool(
                    !matches!(map.get(&key), V::Na) || map.keys.iter().any(|k| equal(k, &key)),
                ),
                F::MapRemove => map.remove(&key),
                F::MapSize => V::Int(map.keys.len() as i64),
                _ => {
                    *map = Default::default();
                    V::Na
                }
            }
        }
        F::MapKeys | F::MapValues | F::MapCopy => {
            match ref_id(&a0).and_then(|id| heap.get(id)).cloned() {
                Some(Obj::Map(map)) => match f {
                    F::MapKeys => heap.alloc(Obj::Array(map.keys)),
                    F::MapValues => heap.alloc(Obj::Array(map.values)),
                    _ => heap.alloc(Obj::Map(map)),
                },
                _ => return Err("expected a map".to_owned()),
            }
        }
        F::MapPutAll => {
            let Some(Obj::Map(other)) = ref_id(&arg(args, 1)).and_then(|id| heap.get(id)).cloned()
            else {
                return Err("expected a map".to_owned());
            };
            let Some(id) = ref_id(&a0) else {
                return Err("the map is na".to_owned());
            };
            if let Some(Obj::Map(map)) = heap.get_mut(id) {
                for (k, v) in other.keys.into_iter().zip(other.values) {
                    map.put(k, v);
                }
            }
            V::Na
        }
        F::PointNew | F::PointFromTime | F::PointFromIndex | F::PointNow => {
            let (time, index, price) = match f {
                F::PointNew => (arg(args, 0), arg(args, 1), arg(args, 2)),
                F::PointFromTime => (arg(args, 0), V::Na, arg(args, 1)),
                F::PointFromIndex => (V::Na, arg(args, 0), arg(args, 1)),
                _ => (V::Int(env.time), V::Int(env.bar_index), arg(args, 0)),
            };
            heap.alloc(Obj::Struct {
                ty: POINT_TYPE,
                fields: vec![time, index, price],
            })
        }
        F::PointCopy => match ref_id(&a0).and_then(|id| heap.get(id)).cloned() {
            Some(obj) => heap.alloc(obj),
            None => V::Na,
        },
        F::StrSplit => {
            let text = string(args, 0).unwrap_or_default();
            let separator = string(args, 1).unwrap_or_default();
            let parts: Vec<V> = if separator.is_empty() {
                text.chars().map(|c| V::str(&c.to_string())).collect()
            } else {
                text.split(separator.as_str()).map(V::str).collect()
            };
            heap.alloc(Obj::Array(parts))
        }
        F::StrTrim => string(args, 0).map_or(V::Na, |s| V::str(s.trim())),
        F::StrPos => match (string(args, 0), string(args, 1)) {
            (Some(s), Some(t)) => s
                .find(&t)
                .map_or(V::Na, |byte| V::Int(s[..byte].chars().count() as i64)),
            _ => V::Na,
        },
        F::StrReplace => match (string(args, 0), string(args, 1), string(args, 2)) {
            (Some(s), Some(t), Some(r)) => {
                let nth = int(args, 3).unwrap_or(0).max(0) as usize;
                match s.match_indices(&t).nth(nth) {
                    Some((at, _)) => V::str(&format!("{}{}{}", &s[..at], r, &s[at + t.len()..])),
                    None => V::str(&s),
                }
            }
            _ => V::Na,
        },
        F::StrRepeat => {
            let text = string(args, 0).unwrap_or_default();
            let times = int(args, 1).unwrap_or(0).clamp(0, 10_000) as usize;
            let separator = string(args, 2).unwrap_or_default();
            V::str(&vec![text; times].join(&separator))
        }
        F::StrMatch => {
            return Err("str.match (regular expressions) is not supported yet".to_owned());
        }
        // ----- drawings -----
        F::LineNew => {
            let xtime = xloc_time(args, if points { 2 } else { 4 });
            let (x1, y1, x2, y2) = if points {
                let (Some((x1, y1)), Some((x2, y2))) = (
                    point_x(heap, &a0, xtime),
                    point_x(heap, &arg(args, 1), xtime),
                ) else {
                    return Ok(V::Na);
                };
                (x1, y1, x2, y2)
            } else {
                (
                    int(args, 0).unwrap_or(0),
                    num(args, 1),
                    int(args, 2).unwrap_or(0),
                    num(args, 3),
                )
            };
            let o = if points { 2 } else { 4 };
            let obj = LineObj {
                x1,
                y1,
                x2,
                y2,
                xtime,
                extend: string(args, o + 1).map_or(0, |s| extend_of(&s)),
                color: color(args, o + 2).unwrap_or(Some(BLUE)),
                style: string(args, o + 3).map_or(0, |s| line_style(&s)),
                width: if given(args, o + 4) {
                    num(args, o + 4) as f32
                } else {
                    1.0
                },
                group: String::new(),
                deleted: false,
            };
            let id = heap.alloc(Obj::Line(obj));
            if let V::Ref(raw) = id {
                env.draw.register(heap, raw);
            }
            id
        }
        F::LabelNew => {
            let o = if points { 1 } else { 2 };
            let xtime = xloc_time(args, o + 1);
            let (x, y) = if points {
                match point_x(heap, &a0, xtime) {
                    Some(p) => p,
                    None => return Ok(V::Na),
                }
            } else {
                (int(args, 0).unwrap_or(0), num(args, 1))
            };
            let obj = LabelObj {
                x,
                y,
                xtime,
                anchor: string(args, o + 2).map_or_else(Default::default, |s| anchor_of(&s)),
                text: string(args, o).unwrap_or_default(),
                color: color(args, o + 3).unwrap_or(Some(BLUE)),
                style: string(args, o + 4).map_or_else(Default::default, |s| label_style(&s)),
                text_color: color(args, o + 5).unwrap_or(Some(0xffff_ffff)),
                size: string(args, o + 6).map_or(12.0, |s| text_size(&s)),
                align: string(args, o + 7).map_or(DrawAlign::Center, |s| align_of(&s)),
                tooltip: string(args, o + 8).unwrap_or_default(),
                mono: mono(args, o + 9),
                group: String::new(),
                deleted: false,
            };
            let id = heap.alloc(Obj::Label(obj));
            if let V::Ref(raw) = id {
                env.draw.register(heap, raw);
            }
            id
        }
        F::BoxNew => {
            let o = if points { 2 } else { 4 };
            let xtime = xloc_time(args, o + 4);
            let (left, top, right, bottom) = if points {
                let (Some((l, t)), Some((r, b))) = (
                    point_x(heap, &a0, xtime),
                    point_x(heap, &arg(args, 1), xtime),
                ) else {
                    return Ok(V::Na);
                };
                (l, t, r, b)
            } else {
                (
                    int(args, 0).unwrap_or(0),
                    num(args, 1),
                    int(args, 2).unwrap_or(0),
                    num(args, 3),
                )
            };
            let obj = BoxObj {
                left,
                top,
                right,
                bottom,
                xtime,
                border: color(args, o).unwrap_or(Some(BLUE)),
                border_width: if given(args, o + 1) {
                    num(args, o + 1) as f32
                } else {
                    1.0
                },
                border_style: string(args, o + 2).map_or(0, |s| line_style(&s)),
                extend: string(args, o + 3).map_or(0, |s| extend_of(&s)),
                bg: color(args, o + 5).unwrap_or(Some(BLUE)),
                text: string(args, o + 6).unwrap_or_default(),
                text_size: string(args, o + 7).map_or(0.0, |s| text_size(&s)),
                text_color: color(args, o + 8).unwrap_or(Some(0xff00_0000)),
                halign: string(args, o + 9).map_or(DrawAlign::Center, |s| align_of(&s)),
                valign: string(args, o + 10).map_or(DrawAlign::Center, |s| align_of(&s)),
                mono: mono(args, o + 12),
                group: String::new(),
                deleted: false,
            };
            let id = heap.alloc(Obj::Box(obj));
            if let V::Ref(raw) = id {
                env.draw.register(heap, raw);
            }
            id
        }
        F::PolylineNew => {
            let xtime = xloc_time(args, 3);
            let items = array_of(heap, &a0)?;
            let points: Vec<(i64, f64)> = items
                .iter()
                .filter_map(|p| point_x(heap, p, xtime))
                .collect();
            let obj = PolylineObj {
                points,
                xtime,
                closed: arg(args, 2).truthy(),
                color: color(args, 4).unwrap_or(Some(BLUE)),
                fill: color(args, 5).unwrap_or(None),
                style: string(args, 6).map_or(0, |s| line_style(&s)),
                width: if given(args, 7) {
                    num(args, 7) as f32
                } else {
                    1.0
                },
                deleted: false,
            };
            let id = heap.alloc(Obj::Polyline(obj));
            if let V::Ref(raw) = id {
                env.draw.register(heap, raw);
            }
            id
        }
        F::LinefillNew => {
            let (Some(l1), Some(l2)) = (ref_id(&a0), ref_id(&arg(args, 1))) else {
                return Ok(V::Na);
            };
            let id = heap.alloc(Obj::Linefill(LinefillObj {
                line1: l1,
                line2: l2,
                color: color(args, 2).unwrap_or(None),
                deleted: false,
            }));
            if let V::Ref(raw) = id {
                env.draw.register(heap, raw);
            }
            id
        }
        F::TableNew => {
            let columns = int(args, 1).unwrap_or(1).clamp(1, 100) as usize;
            let rows = int(args, 2).unwrap_or(1).clamp(1, 100) as usize;
            let obj = TableObj {
                position: string(args, 0).map_or(8, |s| position_of(&s)),
                columns,
                rows,
                bg: color(args, 3).unwrap_or(None),
                frame_color: color(args, 4).unwrap_or(None),
                frame_width: num(args, 5).max(0.0) as f32,
                border_color: color(args, 6).unwrap_or(None),
                border_width: num(args, 7).max(0.0) as f32,
                cells: vec![None; columns * rows],
                merges: Vec::new(),
                scroll: None,
                collapse: Vec::new(),
                deleted: false,
            };
            let id = heap.alloc(Obj::Table(obj));
            if let V::Ref(raw) = id {
                env.draw.register(heap, raw);
            }
            id
        }
        F::LineDelete
        | F::LabelDelete
        | F::BoxDelete
        | F::PolylineDelete
        | F::LinefillDelete
        | F::TableDelete => {
            if let Some(id) = ref_id(&a0) {
                env.draw.delete(heap, id);
            }
            V::Na
        }
        F::LineCopy | F::LabelCopy | F::BoxCopy => match ref_id(&a0) {
            Some(id) if is_live(heap, id) => {
                let obj = heap.get(id).cloned().expect("live");
                let copy = heap.alloc(obj);
                if let V::Ref(raw) = copy {
                    env.draw.register(heap, raw);
                }
                copy
            }
            _ => V::Na,
        },
        _ => return drawing_access(env, f, args),
    })
}

fn to_text(value: &V) -> String {
    match value {
        V::Str(s) => s.to_string(),
        V::Int(i) => i.to_string(),
        V::Float(x) => format_number(*x),
        V::Bool(b) => b.to_string(),
        V::Na => "NaN".to_owned(),
        _ => String::new(),
    }
}

/// Getters and setters of drawings.
fn drawing_access(env: &mut Env, f: F, args: &[Option<V>]) -> R {
    let Some(id) = ref_id(&arg(args, 0)) else {
        return Ok(V::Na);
    };
    if !is_live(env.heap, id) {
        return Ok(V::Na);
    }
    let point = |env: &Env, index: usize, xtime: bool| point_x(env.heap, &arg(args, index), xtime);
    let x_of = |index: usize| int(args, index).unwrap_or(0);
    // read points before borrowing the object mutably
    let first_point = |env: &Env| -> Option<(i64, f64)> {
        let xtime = match env.heap.get(id) {
            Some(Obj::Line(l)) => l.xtime,
            Some(Obj::Label(l)) => l.xtime,
            Some(Obj::Box(b)) => b.xtime,
            _ => false,
        };
        point(env, 1, xtime)
    };
    let p1 = first_point(env);
    env.draw.dirty = true;
    let result = match env.heap.get_mut(id) {
        Some(Obj::Line(l)) => match f {
            F::LineGetX1 => V::Int(l.x1),
            F::LineGetY1 => V::float(l.y1),
            F::LineGetX2 => V::Int(l.x2),
            F::LineGetY2 => V::float(l.y2),
            F::LineGetPrice => {
                let x = num(args, 1);
                if l.x2 == l.x1 {
                    V::float(l.y1)
                } else {
                    V::float(l.y1 + (l.y2 - l.y1) * (x - l.x1 as f64) / (l.x2 - l.x1) as f64)
                }
            }
            F::LineSetX1 => {
                l.x1 = x_of(1);
                V::Na
            }
            F::LineSetY1 => {
                l.y1 = num(args, 1);
                V::Na
            }
            F::LineSetX2 => {
                l.x2 = x_of(1);
                V::Na
            }
            F::LineSetY2 => {
                l.y2 = num(args, 1);
                V::Na
            }
            F::LineSetXy1 => {
                l.x1 = x_of(1);
                l.y1 = num(args, 2);
                V::Na
            }
            F::LineSetXy2 => {
                l.x2 = x_of(1);
                l.y2 = num(args, 2);
                V::Na
            }
            F::LineSetColor => {
                l.color = color(args, 1).unwrap_or(None);
                V::Na
            }
            F::LineSetGroup => {
                l.group = string(args, 1).unwrap_or_default();
                V::Na
            }
            F::LineSetWidth => {
                l.width = num(args, 1) as f32;
                V::Na
            }
            F::LineSetStyle => {
                l.style = string(args, 1).map_or(0, |s| line_style(&s));
                V::Na
            }
            F::LineSetExtend => {
                l.extend = string(args, 1).map_or(0, |s| extend_of(&s));
                V::Na
            }
            F::LineSetXloc => {
                l.x1 = x_of(1);
                l.x2 = x_of(2);
                l.xtime = xloc_time(args, 3);
                V::Na
            }
            F::LineSetFirstPoint => {
                if let Some((x, y)) = p1 {
                    l.x1 = x;
                    l.y1 = y;
                }
                V::Na
            }
            F::LineSetSecondPoint => {
                if let Some((x, y)) = p1 {
                    l.x2 = x;
                    l.y2 = y;
                }
                V::Na
            }
            _ => return Err(format!("{f:?} does not apply to a line")),
        },
        Some(Obj::Label(l)) => match f {
            F::LabelGetX => V::Int(l.x),
            F::LabelGetY => V::float(l.y),
            F::LabelGetText => V::str(&l.text),
            F::LabelSetX => {
                l.x = x_of(1);
                V::Na
            }
            F::LabelSetY => {
                l.y = num(args, 1);
                V::Na
            }
            F::LabelSetXy => {
                l.x = x_of(1);
                l.y = num(args, 2);
                V::Na
            }
            F::LabelSetText => {
                l.text = string(args, 1).unwrap_or_default();
                V::Na
            }
            F::LabelSetColor => {
                l.color = color(args, 1).unwrap_or(None);
                V::Na
            }
            F::LabelSetTextColor => {
                l.text_color = color(args, 1).unwrap_or(None);
                V::Na
            }
            F::LabelSetStyle => {
                l.style = string(args, 1).map_or_else(Default::default, |s| label_style(&s));
                V::Na
            }
            F::LabelSetSize => {
                l.size = string(args, 1).map_or(12.0, |s| text_size(&s));
                V::Na
            }
            F::LabelSetTextAlign => {
                l.align = string(args, 1).map_or(DrawAlign::Center, |s| align_of(&s));
                V::Na
            }
            F::LabelSetGroup => {
                l.group = string(args, 1).unwrap_or_default();
                V::Na
            }
            F::LabelSetTooltip => {
                l.tooltip = string(args, 1).unwrap_or_default();
                V::Na
            }
            F::LabelSetXloc => {
                l.x = x_of(1);
                l.xtime = xloc_time(args, 2);
                V::Na
            }
            F::LabelSetYloc => {
                l.anchor = string(args, 1).map_or_else(Default::default, |s| anchor_of(&s));
                V::Na
            }
            F::LabelSetPoint => {
                if let Some((x, y)) = p1 {
                    l.x = x;
                    l.y = y;
                }
                V::Na
            }
            F::LabelSetFont => {
                l.mono = mono(args, 1);
                V::Na
            }
            _ => return Err(format!("{f:?} does not apply to a label")),
        },
        Some(Obj::Box(b)) => match f {
            F::BoxGetLeft => V::Int(b.left),
            F::BoxGetTop => V::float(b.top),
            F::BoxGetRight => V::Int(b.right),
            F::BoxGetBottom => V::float(b.bottom),
            F::BoxSetLeft => {
                b.left = x_of(1);
                V::Na
            }
            F::BoxSetTop => {
                b.top = num(args, 1);
                V::Na
            }
            F::BoxSetRight => {
                b.right = x_of(1);
                V::Na
            }
            F::BoxSetBottom => {
                b.bottom = num(args, 1);
                V::Na
            }
            F::BoxSetLeftTop => {
                b.left = x_of(1);
                b.top = num(args, 2);
                V::Na
            }
            F::BoxSetRightBottom => {
                b.right = x_of(1);
                b.bottom = num(args, 2);
                V::Na
            }
            F::BoxSetTopLeftPoint => {
                if let Some((x, y)) = p1 {
                    b.left = x;
                    b.top = y;
                }
                V::Na
            }
            F::BoxSetBottomRightPoint => {
                if let Some((x, y)) = p1 {
                    b.right = x;
                    b.bottom = y;
                }
                V::Na
            }
            F::BoxSetBorderColor => {
                b.border = color(args, 1).unwrap_or(None);
                V::Na
            }
            F::BoxSetBorderWidth => {
                b.border_width = num(args, 1) as f32;
                V::Na
            }
            F::BoxSetBorderStyle => {
                b.border_style = string(args, 1).map_or(0, |s| line_style(&s));
                V::Na
            }
            F::BoxSetBgColor => {
                b.bg = color(args, 1).unwrap_or(None);
                V::Na
            }
            F::BoxSetExtend => {
                b.extend = string(args, 1).map_or(0, |s| extend_of(&s));
                V::Na
            }
            F::BoxSetGroup => {
                b.group = string(args, 1).unwrap_or_default();
                V::Na
            }
            F::BoxSetText => {
                b.text = string(args, 1).unwrap_or_default();
                V::Na
            }
            F::BoxSetTextColor => {
                b.text_color = color(args, 1).unwrap_or(None);
                V::Na
            }
            F::BoxSetTextSize => {
                b.text_size = string(args, 1).map_or(0.0, |s| text_size(&s));
                V::Na
            }
            F::BoxSetTextHalign => {
                b.halign = string(args, 1).map_or(DrawAlign::Center, |s| align_of(&s));
                V::Na
            }
            F::BoxSetTextValign => {
                b.valign = string(args, 1).map_or(DrawAlign::Center, |s| align_of(&s));
                V::Na
            }
            F::BoxSetTextFont => {
                b.mono = mono(args, 1);
                V::Na
            }
            F::BoxSetTextWrap => V::Na,
            _ => return Err(format!("{f:?} does not apply to a box")),
        },
        Some(Obj::Linefill(fill)) => match f {
            F::LinefillSetColor => {
                fill.color = color(args, 1).unwrap_or(None);
                V::Na
            }
            F::LinefillGetLine1 => V::Ref(fill.line1),
            F::LinefillGetLine2 => V::Ref(fill.line2),
            _ => return Err(format!("{f:?} does not apply to a linefill")),
        },
        Some(Obj::Table(t)) => table_access(t, f, args)?,
        _ => return Err(format!("{f:?}: not a drawing")),
    };
    Ok(result)
}

fn table_access(t: &mut TableObj, f: F, args: &[Option<V>]) -> R {
    let col = int(args, 1).unwrap_or(0);
    let row = int(args, 2).unwrap_or(0);
    let cell_index = |t: &TableObj| -> Result<usize, String> {
        if col < 0 || row < 0 || col as usize >= t.columns || row as usize >= t.rows {
            return Err(format!(
                "table cell ({col}, {row}) is outside the {} x {} table",
                t.columns, t.rows
            ));
        }
        Ok(row as usize * t.columns + col as usize)
    };
    match f {
        F::TableCell => {
            let at = cell_index(t)?;
            t.cells[at] = Some(CellObj {
                text: string(args, 3).unwrap_or_default(),
                width: num(args, 4).max(0.0) as f32,
                height: num(args, 5).max(0.0) as f32,
                text_color: color(args, 6).unwrap_or(Some(0xff00_0000)),
                halign: string(args, 7).map_or(DrawAlign::Center, |s| align_of(&s)),
                valign: string(args, 8).map_or(DrawAlign::Center, |s| align_of(&s)),
                size: string(args, 9).map_or(12.0, |s| text_size(&s)),
                bg: color(args, 10).unwrap_or(None),
                tooltip: string(args, 11).unwrap_or_default(),
                mono: mono(args, 12),
                link: None,
            });
        }
        F::TableClear => {
            let c1 = int(args, 3).unwrap_or(col);
            let r1 = int(args, 4).unwrap_or(row);
            for r in row.max(0)..=r1.min(t.rows as i64 - 1) {
                for c in col.max(0)..=c1.min(t.columns as i64 - 1) {
                    t.cells[r as usize * t.columns + c as usize] = None;
                }
            }
            t.merges.retain(|(c0, r0, _, _)| {
                !((col..=c1).contains(&(*c0 as i64)) && (row..=r1).contains(&(*r0 as i64)))
            });
            // clearing the whole table also clears its collapse ranges
            if col <= 0 && row <= 0 && c1 >= t.columns as i64 - 1 && r1 >= t.rows as i64 - 1 {
                t.collapse.clear();
            }
        }
        F::TableMergeCells => {
            let c1 = int(args, 3).unwrap_or(col).max(col) as usize;
            let r1 = int(args, 4).unwrap_or(row).max(row) as usize;
            t.merges.push((
                col.max(0) as usize,
                row.max(0) as usize,
                c1.min(t.columns - 1),
                r1.min(t.rows - 1),
            ));
        }
        F::TableSetPosition => t.position = string(args, 1).map_or(8, |s| position_of(&s)),
        F::TableSetBgColor => t.bg = color(args, 1).unwrap_or(None),
        F::TableSetFrameColor => t.frame_color = color(args, 1).unwrap_or(None),
        F::TableSetFrameWidth => t.frame_width = num(args, 1).max(0.0) as f32,
        F::TableSetBorderColor => t.border_color = color(args, 1).unwrap_or(None),
        F::TableSetBorderWidth => t.border_width = num(args, 1).max(0.0) as f32,
        F::TableSetCollapse => {
            // rows first..=last hide while the table is collapsed (several calls: several ranges)
            let first = int(args, 1).unwrap_or(0).max(0) as usize;
            let last = int(args, 2).unwrap_or(first as i64).max(0) as usize;
            if last >= first && first < t.rows && !t.collapse.contains(&(first, last)) {
                t.collapse.push((first, last.min(t.rows - 1)));
            }
        }
        F::TableSetScroll => {
            let first = int(args, 1).unwrap_or(0).max(0) as usize;
            let last = int(args, 2).unwrap_or(0).max(0) as usize;
            let visible = int(args, 3).unwrap_or(0).max(0) as usize;
            t.scroll = (visible > 0 && last >= first && last < t.rows)
                .then_some((first, last, visible));
        }
        _ => {
            let at = cell_index(t)?;
            let cell = t.cells[at].get_or_insert_with(|| CellObj {
                size: 12.0,
                text_color: Some(0xff00_0000),
                ..Default::default()
            });
            match f {
                F::TableCellSetText => cell.text = string(args, 3).unwrap_or_default(),
                F::TableCellSetTextColor => cell.text_color = color(args, 3).unwrap_or(None),
                F::TableCellSetBgColor => cell.bg = color(args, 3).unwrap_or(None),
                F::TableCellSetTextSize => {
                    cell.size = string(args, 3).map_or(12.0, |s| text_size(&s))
                }
                F::TableCellSetTextHalign => {
                    cell.halign = string(args, 3).map_or(DrawAlign::Center, |s| align_of(&s))
                }
                F::TableCellSetTextValign => {
                    cell.valign = string(args, 3).map_or(DrawAlign::Center, |s| align_of(&s))
                }
                F::TableCellSetWidth => cell.width = num(args, 3).max(0.0) as f32,
                F::TableCellSetHeight => cell.height = num(args, 3).max(0.0) as f32,
                F::TableCellSetTextFont => cell.mono = mono(args, 3),
                F::TableCellSetTooltip => cell.tooltip = string(args, 3).unwrap_or_default(),
                F::TableCellSetLink => {
                    cell.link = int(args, 3).map(|t| (t, string(args, 4).unwrap_or_default()))
                }
                _ => return Err(format!("{f:?} does not apply to a table")),
            }
        }
    }
    Ok(V::Na)
}
