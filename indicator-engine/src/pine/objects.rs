//! Pine reference objects: arrays, matrices, maps, user-defined type objects,
//! `chart.point` and drawings, kept in a copy-on-write heap.
//!
//! The heap is part of the instance state. A preview of the open bar clones
//! the state; objects are `Arc`s, so the clone is cheap and only the objects
//! the preview changes are copied (`Arc::make_mut`).

use super::drawings::{BoxObj, LabelObj, LineObj, LinefillObj, PolylineObj, TableObj};
use super::value::V;
use std::collections::HashMap;
use std::sync::Arc;

/// Type id of the built-in `chart.point` (fields time, index, price).
pub const POINT_TYPE: u32 = u32::MAX;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MapKey {
    Int(i64),
    Float(u64),
    Bool(bool),
    Color(u32),
    Str(Arc<str>),
}

impl MapKey {
    pub fn of(value: &V) -> Option<Self> {
        Some(match value {
            V::Int(v) => Self::Int(*v),
            V::Float(v) => Self::Float(v.to_bits()),
            V::Bool(v) => Self::Bool(*v),
            V::Color(v) => Self::Color(*v),
            V::Str(v) => Self::Str(v.clone()),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct MapObj {
    pub keys: Vec<V>,
    pub values: Vec<V>,
    pub index: HashMap<MapKey, usize>,
}

impl MapObj {
    pub fn get(&self, key: &V) -> V {
        MapKey::of(key)
            .and_then(|k| self.index.get(&k))
            .map_or(V::Na, |i| self.values[*i].clone())
    }

    pub fn put(&mut self, key: V, value: V) -> V {
        let Some(k) = MapKey::of(&key) else {
            return V::Na;
        };
        match self.index.get(&k) {
            Some(i) => std::mem::replace(&mut self.values[*i], value),
            None => {
                self.index.insert(k, self.keys.len());
                self.keys.push(key);
                self.values.push(value);
                V::Na
            }
        }
    }

    pub fn remove(&mut self, key: &V) -> V {
        let Some(k) = MapKey::of(key) else {
            return V::Na;
        };
        let Some(i) = self.index.remove(&k) else {
            return V::Na;
        };
        self.keys.remove(i);
        let old = self.values.remove(i);
        for slot in self.index.values_mut() {
            if *slot > i {
                *slot -= 1;
            }
        }
        old
    }
}

#[derive(Debug, Clone)]
pub enum Obj {
    Array(Vec<V>),
    Matrix {
        rows: usize,
        cols: usize,
        data: Vec<V>,
    },
    Map(MapObj),
    Struct {
        ty: u32,
        fields: Vec<V>,
    },
    Line(LineObj),
    Label(LabelObj),
    Box(BoxObj),
    Polyline(PolylineObj),
    Linefill(LinefillObj),
    Table(TableObj),
}

/// What a value is, for method dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Array,
    Matrix,
    Map,
    Struct(u32),
    Line,
    Label,
    Box,
    Polyline,
    Linefill,
    Table,
    Str,
    Other,
}

impl Kind {
    /// The `kind` a method's first-parameter type annotation names.
    pub fn of_type(ty: &str, user_type: impl Fn(&str) -> Option<u32>) -> Option<Kind> {
        let ty = ty.trim();
        if ty.starts_with("array") || ty.ends_with("[]") {
            return Some(Kind::Array);
        }
        if ty.starts_with("matrix") {
            return Some(Kind::Matrix);
        }
        if ty.starts_with("map") {
            return Some(Kind::Map);
        }
        Some(match ty {
            "line" => Kind::Line,
            "label" => Kind::Label,
            "box" => Kind::Box,
            "polyline" => Kind::Polyline,
            "linefill" => Kind::Linefill,
            "table" => Kind::Table,
            "string" => Kind::Str,
            "chart.point" => Kind::Struct(POINT_TYPE),
            "int" | "float" | "bool" | "color" => Kind::Other,
            other => Kind::Struct(user_type(other)?),
        })
    }

    pub fn namespace(self) -> &'static str {
        match self {
            Kind::Array => "array",
            Kind::Matrix => "matrix",
            Kind::Map => "map",
            Kind::Struct(POINT_TYPE) => "chart.point",
            Kind::Struct(_) => "",
            Kind::Line => "line",
            Kind::Label => "label",
            Kind::Box => "box",
            Kind::Polyline => "polyline",
            Kind::Linefill => "linefill",
            Kind::Table => "table",
            Kind::Str => "str",
            Kind::Other => "",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Heap {
    objs: Vec<Option<Arc<Obj>>>,
    free: Vec<u32>,
    pub live: usize,
    pub next_gc: usize,
}

impl Heap {
    pub fn alloc(&mut self, obj: Obj) -> V {
        self.live += 1;
        let obj = Some(Arc::new(obj));
        match self.free.pop() {
            Some(id) => {
                self.objs[id as usize] = obj;
                V::Ref(id)
            }
            None => {
                self.objs.push(obj);
                V::Ref((self.objs.len() - 1) as u32)
            }
        }
    }

    pub fn get(&self, id: u32) -> Option<&Obj> {
        self.objs.get(id as usize)?.as_deref()
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Obj> {
        self.objs.get_mut(id as usize)?.as_mut().map(Arc::make_mut)
    }

    pub fn kind(&self, value: &V) -> Kind {
        match value {
            V::Str(_) => Kind::Str,
            V::Ref(id) => match self.get(*id) {
                Some(Obj::Array(_)) => Kind::Array,
                Some(Obj::Matrix { .. }) => Kind::Matrix,
                Some(Obj::Map(_)) => Kind::Map,
                Some(Obj::Struct { ty, .. }) => Kind::Struct(*ty),
                Some(Obj::Line(_)) => Kind::Line,
                Some(Obj::Label(_)) => Kind::Label,
                Some(Obj::Box(_)) => Kind::Box,
                Some(Obj::Polyline(_)) => Kind::Polyline,
                Some(Obj::Linefill(_)) => Kind::Linefill,
                Some(Obj::Table(_)) => Kind::Table,
                None => Kind::Other,
            },
            _ => Kind::Other,
        }
    }

    /// Free every object not reachable from `roots` (mark and sweep).
    pub fn collect(&mut self, roots: &[V]) {
        let mut marked = vec![false; self.objs.len()];
        let mut stack: Vec<u32> = Vec::new();
        let push = |value: &V, stack: &mut Vec<u32>| match value {
            V::Ref(id) => stack.push(*id),
            V::Tuple(items) => {
                for item in items.iter() {
                    if let V::Ref(id) = item {
                        stack.push(*id);
                    }
                }
            }
            _ => {}
        };
        for root in roots {
            push(root, &mut stack);
        }
        while let Some(id) = stack.pop() {
            let index = id as usize;
            if index >= marked.len() || marked[index] {
                continue;
            }
            marked[index] = true;
            let Some(obj) = self.get(id) else { continue };
            match obj {
                Obj::Array(items)
                | Obj::Matrix { data: items, .. }
                | Obj::Struct { fields: items, .. } => {
                    for item in items {
                        push(item, &mut stack);
                    }
                }
                Obj::Map(map) => {
                    for item in map.keys.iter().chain(&map.values) {
                        push(item, &mut stack);
                    }
                }
                Obj::Linefill(fill) => {
                    stack.push(fill.line1);
                    stack.push(fill.line2);
                }
                _ => {}
            }
        }
        self.free.clear();
        self.live = 0;
        for (index, slot) in self.objs.iter_mut().enumerate() {
            if marked[index] {
                self.live += 1;
            } else {
                *slot = None;
            }
        }
        while self.objs.last().is_some_and(Option::is_none) {
            self.objs.pop();
        }
        for (index, slot) in self.objs.iter().enumerate() {
            if slot.is_none() {
                self.free.push(index as u32);
            }
        }
        self.free.reverse();
        self.next_gc = (self.live * 2).max(4096);
    }
}

/// Object functions callable as `ns.fn(obj, ...)` or `obj.fn(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F {
    // array
    ArrayNew,
    ArrayFrom,
    ArrayPush,
    ArrayPop,
    ArrayShift,
    ArrayUnshift,
    ArrayInsert,
    ArrayRemove,
    ArrayGet,
    ArraySet,
    ArraySize,
    ArrayClear,
    ArrayFill,
    ArrayIncludes,
    ArrayIndexOf,
    ArrayLastIndexOf,
    ArraySlice,
    ArrayConcat,
    ArrayCopy,
    ArrayReverse,
    ArraySort,
    ArraySortIndices,
    ArrayMax,
    ArrayMin,
    ArraySum,
    ArrayAvg,
    ArrayMedian,
    ArrayMode,
    ArrayRange,
    ArrayStdev,
    ArrayVariance,
    ArrayFirst,
    ArrayLast,
    ArrayJoin,
    ArrayEvery,
    ArraySome,
    ArrayAbs,
    ArrayBinarySearch,
    ArrayPercentileNearestRank,
    ArrayPercentRank,
    ArrayStandardize,
    ArrayCovariance,
    // matrix
    MatrixNew,
    MatrixGet,
    MatrixSet,
    MatrixRows,
    MatrixColumns,
    MatrixFill,
    MatrixCopy,
    MatrixRow,
    MatrixCol,
    MatrixAddRow,
    MatrixAddCol,
    MatrixRemoveRow,
    MatrixRemoveCol,
    MatrixElementsCount,
    MatrixSum,
    MatrixMax,
    MatrixMin,
    MatrixAvg,
    // map
    MapNew,
    MapPut,
    MapGet,
    MapContains,
    MapRemove,
    MapSize,
    MapKeys,
    MapValues,
    MapClear,
    MapCopy,
    MapPutAll,
    // chart.point
    PointNew,
    PointFromTime,
    PointFromIndex,
    PointNow,
    PointCopy,
    // str (method syntax on strings)
    StrSplit,
    StrTrim,
    StrPos,
    StrReplace,
    StrRepeat,
    StrMatch,
    // drawings
    LineNew,
    LineDelete,
    LineCopy,
    LineGetX1,
    LineGetY1,
    LineGetX2,
    LineGetY2,
    LineGetPrice,
    LineSetX1,
    LineSetY1,
    LineSetX2,
    LineSetY2,
    LineSetXy1,
    LineSetXy2,
    LineSetColor,
    LineSetWidth,
    LineSetGroup,
    LineSetStyle,
    LineSetExtend,
    LineSetXloc,
    LineSetFirstPoint,
    LineSetSecondPoint,
    LabelNew,
    LabelDelete,
    LabelCopy,
    LabelGetX,
    LabelGetY,
    LabelGetText,
    LabelSetX,
    LabelSetY,
    LabelSetXy,
    LabelSetText,
    LabelSetColor,
    LabelSetTextColor,
    LabelSetStyle,
    LabelSetSize,
    LabelSetTextAlign,
    LabelSetTooltip,
    LabelSetGroup,
    LabelSetXloc,
    LabelSetYloc,
    LabelSetPoint,
    LabelSetFont,
    BoxNew,
    BoxDelete,
    BoxCopy,
    BoxGetLeft,
    BoxGetTop,
    BoxGetRight,
    BoxGetBottom,
    BoxSetLeft,
    BoxSetTop,
    BoxSetRight,
    BoxSetBottom,
    BoxSetLeftTop,
    BoxSetRightBottom,
    BoxSetTopLeftPoint,
    BoxSetBottomRightPoint,
    BoxSetBorderColor,
    BoxSetBorderWidth,
    BoxSetBorderStyle,
    BoxSetBgColor,
    BoxSetExtend,
    BoxSetText,
    BoxSetGroup,
    BoxSetTextColor,
    BoxSetTextSize,
    BoxSetTextHalign,
    BoxSetTextValign,
    BoxSetTextFont,
    BoxSetTextWrap,
    PolylineNew,
    PolylineDelete,
    LinefillNew,
    LinefillDelete,
    LinefillSetColor,
    LinefillGetLine1,
    LinefillGetLine2,
    TableNew,
    TableDelete,
    TableCell,
    TableClear,
    TableMergeCells,
    TableSetPosition,
    TableSetBgColor,
    TableSetFrameColor,
    TableSetFrameWidth,
    TableSetBorderColor,
    TableSetBorderWidth,
    TableSetScroll,
    TableSetCollapse,
    TableCellSetText,
    TableCellSetTextColor,
    TableCellSetBgColor,
    TableCellSetTextSize,
    TableCellSetTextHalign,
    TableCellSetTextValign,
    TableCellSetWidth,
    TableCellSetHeight,
    TableCellSetTextFont,
    TableCellSetTooltip,
    TableCellSetLink,
}

const ARR: &[&str] = &["id"];
const LINE_NEW: &[&str] = &[
    "x1",
    "y1",
    "x2",
    "y2",
    "xloc",
    "extend",
    "color",
    "style",
    "width",
    "force_overlay",
];
const LABEL_NEW: &[&str] = &[
    "x",
    "y",
    "text",
    "xloc",
    "yloc",
    "color",
    "style",
    "textcolor",
    "size",
    "textalign",
    "tooltip",
    "text_font_family",
    "force_overlay",
    "text_formatting",
];
const BOX_NEW: &[&str] = &[
    "left",
    "top",
    "right",
    "bottom",
    "border_color",
    "border_width",
    "border_style",
    "extend",
    "xloc",
    "bgcolor",
    "text",
    "text_size",
    "text_color",
    "text_halign",
    "text_valign",
    "text_wrap",
    "text_font_family",
    "force_overlay",
    "text_formatting",
];

/// (`namespace.name`, function, parameter names). Variadic functions list no names.
pub const SIGNATURES: &[(&str, F, &[&str])] = &[
    ("array.new", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_float", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_int", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_bool", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_string", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_color", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_line", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_label", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_box", F::ArrayNew, &["size", "initial_value"]),
    ("array.new_table", F::ArrayNew, &["size", "initial_value"]),
    (
        "array.new_linefill",
        F::ArrayNew,
        &["size", "initial_value"],
    ),
    ("array.from", F::ArrayFrom, &[]),
    ("array.push", F::ArrayPush, &["id", "value"]),
    ("array.pop", F::ArrayPop, ARR),
    ("array.shift", F::ArrayShift, ARR),
    ("array.unshift", F::ArrayUnshift, &["id", "value"]),
    ("array.insert", F::ArrayInsert, &["id", "index", "value"]),
    ("array.remove", F::ArrayRemove, &["id", "index"]),
    ("array.get", F::ArrayGet, &["id", "index"]),
    ("array.set", F::ArraySet, &["id", "index", "value"]),
    ("array.size", F::ArraySize, ARR),
    ("array.clear", F::ArrayClear, ARR),
    (
        "array.fill",
        F::ArrayFill,
        &["id", "value", "index_from", "index_to"],
    ),
    ("array.includes", F::ArrayIncludes, &["id", "value"]),
    ("array.indexof", F::ArrayIndexOf, &["id", "value"]),
    ("array.lastindexof", F::ArrayLastIndexOf, &["id", "value"]),
    (
        "array.slice",
        F::ArraySlice,
        &["id", "index_from", "index_to"],
    ),
    ("array.concat", F::ArrayConcat, &["id1", "id2"]),
    ("array.copy", F::ArrayCopy, ARR),
    ("array.reverse", F::ArrayReverse, ARR),
    ("array.sort", F::ArraySort, &["id", "order"]),
    ("array.sort_indices", F::ArraySortIndices, &["id", "order"]),
    ("array.max", F::ArrayMax, &["id", "nth"]),
    ("array.min", F::ArrayMin, &["id", "nth"]),
    ("array.sum", F::ArraySum, ARR),
    ("array.avg", F::ArrayAvg, ARR),
    ("array.median", F::ArrayMedian, ARR),
    ("array.mode", F::ArrayMode, ARR),
    ("array.range", F::ArrayRange, ARR),
    ("array.stdev", F::ArrayStdev, &["id", "biased"]),
    ("array.variance", F::ArrayVariance, &["id", "biased"]),
    ("array.first", F::ArrayFirst, ARR),
    ("array.last", F::ArrayLast, ARR),
    ("array.join", F::ArrayJoin, &["id", "separator"]),
    ("array.every", F::ArrayEvery, ARR),
    ("array.some", F::ArraySome, ARR),
    ("array.abs", F::ArrayAbs, ARR),
    ("array.binary_search", F::ArrayBinarySearch, &["id", "val"]),
    (
        "array.percentile_nearest_rank",
        F::ArrayPercentileNearestRank,
        &["id", "percentage"],
    ),
    ("array.percentrank", F::ArrayPercentRank, &["id", "index"]),
    ("array.standardize", F::ArrayStandardize, ARR),
    (
        "array.covariance",
        F::ArrayCovariance,
        &["id1", "id2", "biased"],
    ),
    (
        "matrix.new",
        F::MatrixNew,
        &["rows", "columns", "initial_value"],
    ),
    ("matrix.get", F::MatrixGet, &["id", "row", "column"]),
    (
        "matrix.set",
        F::MatrixSet,
        &["id", "row", "column", "value"],
    ),
    ("matrix.rows", F::MatrixRows, ARR),
    ("matrix.columns", F::MatrixColumns, ARR),
    (
        "matrix.fill",
        F::MatrixFill,
        &[
            "id",
            "value",
            "from_row",
            "to_row",
            "from_column",
            "to_column",
        ],
    ),
    ("matrix.copy", F::MatrixCopy, ARR),
    ("matrix.row", F::MatrixRow, &["id", "row"]),
    ("matrix.col", F::MatrixCol, &["id", "column"]),
    (
        "matrix.add_row",
        F::MatrixAddRow,
        &["id", "row", "array_id"],
    ),
    (
        "matrix.add_col",
        F::MatrixAddCol,
        &["id", "column", "array_id"],
    ),
    ("matrix.remove_row", F::MatrixRemoveRow, &["id", "row"]),
    ("matrix.remove_col", F::MatrixRemoveCol, &["id", "column"]),
    ("matrix.elements_count", F::MatrixElementsCount, ARR),
    ("matrix.sum", F::MatrixSum, ARR),
    ("matrix.max", F::MatrixMax, ARR),
    ("matrix.min", F::MatrixMin, ARR),
    ("matrix.avg", F::MatrixAvg, ARR),
    ("map.new", F::MapNew, &[]),
    ("map.put", F::MapPut, &["id", "key", "value"]),
    ("map.get", F::MapGet, &["id", "key"]),
    ("map.contains", F::MapContains, &["id", "key"]),
    ("map.remove", F::MapRemove, &["id", "key"]),
    ("map.size", F::MapSize, ARR),
    ("map.keys", F::MapKeys, ARR),
    ("map.values", F::MapValues, ARR),
    ("map.clear", F::MapClear, ARR),
    ("map.copy", F::MapCopy, ARR),
    ("map.put_all", F::MapPutAll, &["id", "id2"]),
    ("chart.point.new", F::PointNew, &["time", "index", "price"]),
    (
        "chart.point.from_time",
        F::PointFromTime,
        &["time", "price"],
    ),
    (
        "chart.point.from_index",
        F::PointFromIndex,
        &["index", "price"],
    ),
    ("chart.point.now", F::PointNow, &["price"]),
    ("chart.point.copy", F::PointCopy, ARR),
    ("str.split", F::StrSplit, &["string", "separator"]),
    ("str.trim", F::StrTrim, &["source"]),
    ("str.pos", F::StrPos, &["source", "str"]),
    (
        "str.replace",
        F::StrReplace,
        &["source", "target", "replacement", "occurrence"],
    ),
    (
        "str.repeat",
        F::StrRepeat,
        &["source", "repeat", "separator"],
    ),
    ("str.match", F::StrMatch, &["source", "regex"]),
    ("line.new", F::LineNew, LINE_NEW),
    ("line.delete", F::LineDelete, ARR),
    ("line.copy", F::LineCopy, ARR),
    ("line.get_x1", F::LineGetX1, ARR),
    ("line.get_y1", F::LineGetY1, ARR),
    ("line.get_x2", F::LineGetX2, ARR),
    ("line.get_y2", F::LineGetY2, ARR),
    ("line.get_price", F::LineGetPrice, &["id", "x"]),
    ("line.set_x1", F::LineSetX1, &["id", "x"]),
    ("line.set_y1", F::LineSetY1, &["id", "y"]),
    ("line.set_x2", F::LineSetX2, &["id", "x"]),
    ("line.set_y2", F::LineSetY2, &["id", "y"]),
    ("line.set_xy1", F::LineSetXy1, &["id", "x", "y"]),
    ("line.set_xy2", F::LineSetXy2, &["id", "x", "y"]),
    ("line.set_color", F::LineSetColor, &["id", "color"]),
    ("line.set_width", F::LineSetWidth, &["id", "width"]),
    ("line.set_group", F::LineSetGroup, &["id", "group"]),
    ("line.set_style", F::LineSetStyle, &["id", "style"]),
    ("line.set_extend", F::LineSetExtend, &["id", "extend"]),
    ("line.set_xloc", F::LineSetXloc, &["id", "x1", "x2", "xloc"]),
    (
        "line.set_first_point",
        F::LineSetFirstPoint,
        &["id", "point"],
    ),
    (
        "line.set_second_point",
        F::LineSetSecondPoint,
        &["id", "point"],
    ),
    ("label.new", F::LabelNew, LABEL_NEW),
    ("label.delete", F::LabelDelete, ARR),
    ("label.copy", F::LabelCopy, ARR),
    ("label.get_x", F::LabelGetX, ARR),
    ("label.get_y", F::LabelGetY, ARR),
    ("label.get_text", F::LabelGetText, ARR),
    ("label.set_x", F::LabelSetX, &["id", "x"]),
    ("label.set_y", F::LabelSetY, &["id", "y"]),
    ("label.set_xy", F::LabelSetXy, &["id", "x", "y"]),
    ("label.set_text", F::LabelSetText, &["id", "text"]),
    ("label.set_color", F::LabelSetColor, &["id", "color"]),
    (
        "label.set_textcolor",
        F::LabelSetTextColor,
        &["id", "textcolor"],
    ),
    ("label.set_style", F::LabelSetStyle, &["id", "style"]),
    ("label.set_size", F::LabelSetSize, &["id", "size"]),
    (
        "label.set_textalign",
        F::LabelSetTextAlign,
        &["id", "textalign"],
    ),
    ("label.set_tooltip", F::LabelSetTooltip, &["id", "tooltip"]),
    ("label.set_group", F::LabelSetGroup, &["id", "group"]),
    ("label.set_xloc", F::LabelSetXloc, &["id", "x", "xloc"]),
    ("label.set_yloc", F::LabelSetYloc, &["id", "yloc"]),
    ("label.set_point", F::LabelSetPoint, &["id", "point"]),
    (
        "label.set_text_font_family",
        F::LabelSetFont,
        &["id", "text_font_family"],
    ),
    ("box.new", F::BoxNew, BOX_NEW),
    ("box.delete", F::BoxDelete, ARR),
    ("box.copy", F::BoxCopy, ARR),
    ("box.get_left", F::BoxGetLeft, ARR),
    ("box.get_top", F::BoxGetTop, ARR),
    ("box.get_right", F::BoxGetRight, ARR),
    ("box.get_bottom", F::BoxGetBottom, ARR),
    ("box.set_left", F::BoxSetLeft, &["id", "left"]),
    ("box.set_top", F::BoxSetTop, &["id", "top"]),
    ("box.set_right", F::BoxSetRight, &["id", "right"]),
    ("box.set_bottom", F::BoxSetBottom, &["id", "bottom"]),
    ("box.set_lefttop", F::BoxSetLeftTop, &["id", "left", "top"]),
    (
        "box.set_rightbottom",
        F::BoxSetRightBottom,
        &["id", "right", "bottom"],
    ),
    (
        "box.set_top_left_point",
        F::BoxSetTopLeftPoint,
        &["id", "point"],
    ),
    (
        "box.set_bottom_right_point",
        F::BoxSetBottomRightPoint,
        &["id", "point"],
    ),
    (
        "box.set_border_color",
        F::BoxSetBorderColor,
        &["id", "color"],
    ),
    (
        "box.set_border_width",
        F::BoxSetBorderWidth,
        &["id", "width"],
    ),
    (
        "box.set_border_style",
        F::BoxSetBorderStyle,
        &["id", "style"],
    ),
    ("box.set_bgcolor", F::BoxSetBgColor, &["id", "color"]),
    ("box.set_extend", F::BoxSetExtend, &["id", "extend"]),
    ("box.set_text", F::BoxSetText, &["id", "text"]),
    ("box.set_group", F::BoxSetGroup, &["id", "group"]),
    (
        "box.set_text_color",
        F::BoxSetTextColor,
        &["id", "text_color"],
    ),
    ("box.set_text_size", F::BoxSetTextSize, &["id", "text_size"]),
    (
        "box.set_text_halign",
        F::BoxSetTextHalign,
        &["id", "text_halign"],
    ),
    (
        "box.set_text_valign",
        F::BoxSetTextValign,
        &["id", "text_valign"],
    ),
    (
        "box.set_text_font_family",
        F::BoxSetTextFont,
        &["id", "text_font_family"],
    ),
    ("box.set_text_wrap", F::BoxSetTextWrap, &["id", "text_wrap"]),
    (
        "polyline.new",
        F::PolylineNew,
        &[
            "points",
            "curved",
            "closed",
            "xloc",
            "line_color",
            "fill_color",
            "line_style",
            "line_width",
            "force_overlay",
        ],
    ),
    ("polyline.delete", F::PolylineDelete, ARR),
    ("linefill.new", F::LinefillNew, &["line1", "line2", "color"]),
    ("linefill.delete", F::LinefillDelete, ARR),
    ("linefill.set_color", F::LinefillSetColor, &["id", "color"]),
    ("linefill.get_line1", F::LinefillGetLine1, ARR),
    ("linefill.get_line2", F::LinefillGetLine2, ARR),
    (
        "table.new",
        F::TableNew,
        &[
            "position",
            "columns",
            "rows",
            "bgcolor",
            "frame_color",
            "frame_width",
            "border_color",
            "border_width",
            "force_overlay",
        ],
    ),
    ("table.delete", F::TableDelete, &["table_id"]),
    (
        "table.cell",
        F::TableCell,
        &[
            "table_id",
            "column",
            "row",
            "text",
            "width",
            "height",
            "text_color",
            "text_halign",
            "text_valign",
            "text_size",
            "bgcolor",
            "tooltip",
            "text_font_family",
            "text_formatting",
        ],
    ),
    (
        "table.clear",
        F::TableClear,
        &[
            "table_id",
            "start_column",
            "start_row",
            "end_column",
            "end_row",
        ],
    ),
    (
        "table.merge_cells",
        F::TableMergeCells,
        &[
            "table_id",
            "start_column",
            "start_row",
            "end_column",
            "end_row",
        ],
    ),
    (
        "table.set_position",
        F::TableSetPosition,
        &["table_id", "position"],
    ),
    (
        "table.set_bgcolor",
        F::TableSetBgColor,
        &["table_id", "bgcolor"],
    ),
    (
        "table.set_frame_color",
        F::TableSetFrameColor,
        &["table_id", "frame_color"],
    ),
    (
        "table.set_frame_width",
        F::TableSetFrameWidth,
        &["table_id", "frame_width"],
    ),
    (
        "table.set_border_color",
        F::TableSetBorderColor,
        &["table_id", "border_color"],
    ),
    (
        "table.set_border_width",
        F::TableSetBorderWidth,
        &["table_id", "border_width"],
    ),
    (
        "table.set_collapse",
        F::TableSetCollapse,
        &["table_id", "first_row", "last_row"],
    ),
    (
        "table.set_scroll",
        F::TableSetScroll,
        &["table_id", "first_row", "last_row", "visible_rows"],
    ),
    (
        "table.cell_set_text",
        F::TableCellSetText,
        &["table_id", "column", "row", "text"],
    ),
    (
        "table.cell_set_text_color",
        F::TableCellSetTextColor,
        &["table_id", "column", "row", "text_color"],
    ),
    (
        "table.cell_set_bgcolor",
        F::TableCellSetBgColor,
        &["table_id", "column", "row", "bgcolor"],
    ),
    (
        "table.cell_set_text_size",
        F::TableCellSetTextSize,
        &["table_id", "column", "row", "text_size"],
    ),
    (
        "table.cell_set_text_halign",
        F::TableCellSetTextHalign,
        &["table_id", "column", "row", "text_halign"],
    ),
    (
        "table.cell_set_text_valign",
        F::TableCellSetTextValign,
        &["table_id", "column", "row", "text_valign"],
    ),
    (
        "table.cell_set_width",
        F::TableCellSetWidth,
        &["table_id", "column", "row", "width"],
    ),
    (
        "table.cell_set_height",
        F::TableCellSetHeight,
        &["table_id", "column", "row", "height"],
    ),
    (
        "table.cell_set_text_font_family",
        F::TableCellSetTextFont,
        &["table_id", "column", "row", "text_font_family"],
    ),
    (
        "table.cell_set_tooltip",
        F::TableCellSetTooltip,
        &["table_id", "column", "row", "tooltip"],
    ),
    (
        "table.cell_set_link",
        F::TableCellSetLink,
        &["table_id", "column", "row", "time", "group"],
    ),
];

pub fn signature(name: &str) -> Option<(F, &'static [&'static str])> {
    SIGNATURES
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, f, p)| (*f, *p))
}

/// Overloads taking `chart.point` arguments use other parameter names.
pub fn point_signature(f: F) -> Option<&'static [&'static str]> {
    Some(match f {
        F::LineNew => &[
            "first_point",
            "second_point",
            "xloc",
            "extend",
            "color",
            "style",
            "width",
            "force_overlay",
        ],
        F::LabelNew => &[
            "point",
            "text",
            "xloc",
            "yloc",
            "color",
            "style",
            "textcolor",
            "size",
            "textalign",
            "tooltip",
            "text_font_family",
            "force_overlay",
            "text_formatting",
        ],
        F::BoxNew => &[
            "top_left",
            "bottom_right",
            "border_color",
            "border_width",
            "border_style",
            "extend",
            "xloc",
            "bgcolor",
            "text",
            "text_size",
            "text_color",
            "text_halign",
            "text_valign",
            "text_wrap",
            "text_font_family",
            "force_overlay",
            "text_formatting",
        ],
        _ => return None,
    })
}

pub fn is_variadic(f: F) -> bool {
    matches!(f, F::ArrayFrom)
}
