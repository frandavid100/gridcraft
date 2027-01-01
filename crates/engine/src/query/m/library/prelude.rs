//! Library functions written in M, over the ones written in Rust. They read as the public
//! documentation describes them; each is parsed the first time a query uses it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::super::ast::Expr;
use super::super::value::{MFunc, MValue};

/// The functions, by name. A name that starts with `~` is a part others use, and not a name a
/// query may write.
pub const PRELUDE: &[(&str, &str)] = &[
    // records
    ("Record.Combine", "(records) => List.Accumulate(records, [], (a, b) => a & b)"),
    ("Record.FieldCount", "(record) => List.Count(Record.FieldNames(record))"),
    (
        "Record.FieldOrDefault",
        "(record, field, optional default) =>
            if record <> null and Record.HasFields(record, field) then Record.Field(record, field) else default",
    ),
    ("Record.FromTable", "(table) => Record.FromList(Table.Column(table, \"Value\"), Table.Column(table, \"Name\"))"),
    ("Record.ToList", "(record) => Record.FieldValues(record)"),
    // lists
    ("List.AllTrue", "(list) => List.IsEmpty(List.Select(list, each _ <> true))"),
    ("List.AnyTrue", "(list) => not List.IsEmpty(List.Select(list, each _ = true))"),
    ("List.MatchesAll", "(list, condition) => List.IsEmpty(List.Select(list, each condition(_) <> true))"),
    ("List.MatchesAny", "(list, condition) => not List.IsEmpty(List.Select(list, condition))"),
    ("List.IsDistinct", "(list, optional by) => List.Count(List.Distinct(list, by)) = List.Count(list)"),
    ("List.FindText", "(list, text) => List.Select(list, each #\"~HasText\"(_, text))"),
    (
        "~HasText",
        "(value, text) =>
            if value is record then List.MatchesAny(Record.FieldValues(value), each #\"~HasText\"(_, text))
            else if value is list then List.MatchesAny(value, each #\"~HasText\"(_, text))
            else (try Text.Contains(Text.From(value), text) otherwise false) = true",
    ),
    (
        "List.InsertRange",
        "(list, index, values) =>
            if index > List.Count(list) then error \"The 'index' argument is out of range.\"
            else List.FirstN(list, index) & values & List.Skip(list, index)",
    ),
    (
        "List.RemoveRange",
        "(list, index, optional count) =>
            if index > List.Count(list) then error \"The 'index' argument is out of range.\"
            else List.FirstN(list, index) & List.Skip(list, index + (count ?? 1))",
    ),
    (
        "List.ReplaceRange",
        "(list, index, count, replaceWith) =>
            if index + count > List.Count(list) then error \"The 'count' argument is out of range.\"
            else List.FirstN(list, index) & replaceWith & List.Skip(list, index + count)",
    ),
    (
        "List.ReplaceMatchingItems",
        "(list, replacements) => List.Transform(list, (x) =>
            let hit = List.Select(replacements, (r) => r{0} = x) in if List.IsEmpty(hit) then x else hit{0}{1})",
    ),
    ("List.RemoveMatchingItems", "(list, items, optional by) => List.Select(list, each not List.Contains(items, _, by))"),
    (
        "List.PositionOfAny",
        "(list, values, optional occurrence, optional by) =>
            #\"~Occurrence\"(List.Select(List.Positions(list), (i) => List.Contains(values, list{i}, by)), occurrence)",
    ),
    (
        "~Occurrence",
        "(positions, occurrence) =>
            if occurrence = Occurrence.All then positions
            else if occurrence = Occurrence.Last then List.Last(positions, -1)
            else List.First(positions, -1)",
    ),
    (
        "List.TransformMany",
        "(list, collectionTransform, resultTransform) =>
            List.Combine(List.Transform(list, (x) => List.Transform(collectionTransform(x), (y) => resultTransform(x, y))))",
    ),
    ("List.SingleOrDefault", "(list, optional default) => if List.IsEmpty(list) then default else List.Single(list)"),
    (
        "List.Alternate",
        "(list, count, optional repeatInterval, optional offset) =>
            let from = offset ?? 0,
                skipped = (i) =>
                    if i < from then false
                    else if repeatInterval = null then i - from < count
                    else Number.Mod(i - from, count + repeatInterval) < count
            in List.Transform(List.Select(List.Positions(list), each not skipped(_)), each list{_})",
    ),
    ("List.Times", "(start, count, step) => List.Transform(List.Numbers(0, count), each start + step * _)"),
    ("List.DateTimes", "(start, count, step) => List.Transform(List.Numbers(0, count), each start + step * _)"),
    ("List.DateTimeZones", "(start, count, step) => List.Transform(List.Numbers(0, count), each start + step * _)"),
    ("List.Durations", "(start, count, step) => List.Transform(List.Numbers(0, count), each start + step * _)"),
    (
        "List.Covariance",
        "(numberList1, numberList2) =>
            if List.Count(numberList1) <> List.Count(numberList2) then error \"The lists have different numbers of items.\"
            else let
                pairs = List.Select(List.Zip({numberList1, numberList2}), each _{0} <> null and _{1} <> null),
                a = List.Average(List.Transform(pairs, each _{0})),
                b = List.Average(List.Transform(pairs, each _{1}))
            in List.Average(List.Transform(pairs, each (_{0} - a) * (_{1} - b)))",
    ),
    (
        "List.Modes",
        "(list) =>
            let groups = Table.Group(Table.FromColumns({list}, {\"v\"}), {\"v\"}, {{\"n\", each Table.RowCount(_)}}),
                most = List.Max(Table.Column(groups, \"n\"))
            in Table.Column(Table.SelectRows(groups, each [n] = most), \"v\")",
    ),
    ("List.MaxN", "(list, countOrCondition, optional by, optional includeNulls) => #\"~TopN\"(list, countOrCondition, by, includeNulls, 1)"),
    ("List.MinN", "(list, countOrCondition, optional by, optional includeNulls) => #\"~TopN\"(list, countOrCondition, by, includeNulls, 0)"),
    (
        "~TopN",
        "(list, countOrCondition, by, includeNulls, order) =>
            List.FirstN(List.Sort(if includeNulls = false then List.RemoveNulls(list) else list, {by ?? (each _), order}), countOrCondition)",
    ),
    (
        "List.Percentile",
        "(list, percentiles, optional options) =>
            let sorted = List.Sort(List.RemoveNulls(list)),
                n = List.Count(sorted),
                mode = Record.FieldOrDefault(options, \"PercentileMode\") ?? PercentileMode.ExcelInc,
                at = (r) => let i = Number.RoundDown(r), low = sorted{i} in if r = i then low else low + (sorted{i + 1} - low) * (r - i),
                one = (p) =>
                    if p < 0 or p > 1 then error \"A percentile is a number between 0 and 1.\"
                    else if n = 0 then null
                    else if mode = PercentileMode.SqlDisc then sorted{List.Max({0, Number.RoundUp(p * n) - 1})}
                    else if mode = PercentileMode.ExcelExc then
                        let r = p * (n + 1) - 1 in if r < 0 or r > n - 1 then error \"The percentile is out of range for this many values.\" else at(r)
                    else at(p * (n - 1))
            in if percentiles is list then List.Transform(percentiles, one) else one(percentiles)",
    ),
    ("List.Random", "(count, optional seed) => #\"~Random\"(count, seed)"),
    // tables
    (
        "Table.AggregateTableColumn",
        "(table, column, aggregations) =>
            let names = Table.ColumnNames(table),
                at = List.PositionOf(names, column),
                added = List.Accumulate(aggregations, table, (t, a) => Table.AddColumn(t, a{2}, (row) =>
                    let nested = Record.Field(row, column) in if nested = null then null else a{1}(Table.Column(nested, a{0})))),
                new = List.Transform(aggregations, each _{2})
            in Table.SelectColumns(added, if at < 0 then {column} else List.FirstN(names, at) & new & List.Skip(names, at + 1))",
    ),
    (
        "Table.CombineColumnsToRecord",
        "(table, newColumnName, sourceColumns) =>
            Table.CombineColumns(table, sourceColumns, (values) => Record.FromList(values, sourceColumns), newColumnName)",
    ),
    (
        "Table.Join",
        "(table1, key1, table2, key2, optional joinKind, optional joinAlgorithm) =>
            let columns = Table.ColumnNames(table2)
            in Table.ExpandTableColumn(
                Table.NestedJoin(table1, key1, table2, key2, \"~joined\", joinKind ?? JoinKind.Inner), \"~joined\", columns, columns)",
    ),
    (
        "Table.AddJoinColumn",
        "(table1, key1, table2, key2, newColumnName) =>
            Table.NestedJoin(table1, key1, if table2 is function then table2() else table2, key2, newColumnName, JoinKind.LeftOuter)",
    ),
    (
        "Table.HasColumns",
        "(table, columns) => List.ContainsAll(Table.ColumnNames(table), if columns is list then columns else {columns})",
    ),
    ("Table.TransformRows", "(table, transform) => List.Transform(Table.ToRecords(table), transform)"),
    ("Table.ToColumns", "(table) => List.Transform(Table.ColumnNames(table), each Table.Column(table, _))"),
    (
        "Table.ToList",
        "(table, optional combiner) =>
            List.Transform(Table.ToRows(table), combiner ?? (each Text.Combine(List.Transform(_, each Text.From(_) ?? \"\"), \",\")))",
    ),
    ("Table.Max", "(table, by, optional default) => Table.Last(Table.Sort(table, by), default)"),
    ("Table.Min", "(table, by, optional default) => Table.First(Table.Sort(table, by), default)"),
    ("Table.MaxN", "(table, by, countOrCondition) => Table.FirstN(Table.ReverseRows(Table.Sort(table, by)), countOrCondition)"),
    ("Table.MinN", "(table, by, countOrCondition) => Table.FirstN(Table.Sort(table, by), countOrCondition)"),
    (
        "Table.Partition",
        "(table, column, groups, hash) => List.Transform(List.Numbers(0, groups), (g) =>
            Table.SelectRows(table, (row) => Number.Mod(hash(Record.Field(row, column)), groups) = g))",
    ),
    (
        "Table.Profile",
        "(table) =>
            let one = (name) =>
                let all = Table.Column(table, name),
                    values = List.RemoveNulls(all),
                    numeric = not List.IsEmpty(values) and List.MatchesAll(values, each _ is number),
                    alike = (try List.Min(values) otherwise null) <> null
                in [Column = name,
                    Min = if alike then List.Min(values) else null,
                    Max = if alike then List.Max(values) else null,
                    Average = if numeric then List.Average(values) else null,
                    StandardDeviation = if numeric and List.Count(values) > 1 then List.StandardDeviation(values) else null,
                    Count = List.Count(all),
                    NullCount = List.Count(all) - List.Count(values),
                    DistinctCount = List.Count(List.Distinct(all))]
            in Table.FromRecords(List.Transform(Table.ColumnNames(table), one))",
    ),
    // A row is like the wanted one if the fields that one has (or the ones asked for) are equal.
    (
        "~RowIs",
        "(row, wanted, by) =>
            List.MatchesAll(
                if by = null then Record.FieldNames(wanted) else if by is list then by else {by},
                (f) => (if f is function then f(row) = f(wanted) else Record.Field(row, f) = Record.Field(wanted, f)))",
    ),
    ("Table.Contains", "(table, row, optional by) => List.MatchesAny(Table.ToRecords(table), each #\"~RowIs\"(_, row, by))"),
    ("Table.ContainsAll", "(table, rows, optional by) => List.MatchesAll(rows, each Table.Contains(table, _, by))"),
    ("Table.ContainsAny", "(table, rows, optional by) => List.MatchesAny(rows, each Table.Contains(table, _, by))"),
    (
        "Table.PositionOf",
        "(table, row, optional occurrence, optional by) => Table.PositionOfAny(table, {row}, occurrence, by)",
    ),
    (
        "Table.PositionOfAny",
        "(table, rows, optional occurrence, optional by) =>
            let all = Table.ToRecords(table)
            in #\"~Occurrence\"(List.Select(List.Positions(all), (i) => List.MatchesAny(rows, (r) => #\"~RowIs\"(all{i}, r, by))), occurrence)",
    ),
    (
        "Table.RemoveMatchingRows",
        "(table, rows, optional by) => Table.SelectRows(table, (row) => not List.MatchesAny(rows, (r) => #\"~RowIs\"(row, r, by)))",
    ),
    ("Table.MatchesAllRows", "(table, condition) => List.MatchesAll(Table.ToRecords(table), condition)"),
    ("Table.MatchesAnyRows", "(table, condition) => List.MatchesAny(Table.ToRecords(table), condition)"),
    ("Table.InsertRows", "(table, offset, rows) => Table.ReplaceRows(table, offset, 0, rows)"),
    (
        "Table.ReplaceRows",
        "(table, offset, count, rows) =>
            if offset + count > Table.RowCount(table) then error \"The 'offset' argument is out of range.\"
            else Table.FirstN(table, offset) & Table.FromRecords(rows, Table.ColumnNames(table)) & Table.Skip(table, offset + count)",
    ),
    (
        "Table.Repeat",
        "(table, count) => if count = 0 then Table.FirstN(table, 0) else Table.Combine(List.Repeat({table}, count))",
    ),
    (
        "Table.Split",
        "(table, pageSize) => List.Transform(
            List.Numbers(0, Number.RoundUp(Table.RowCount(table) / pageSize)), each Table.Range(table, _ * pageSize, pageSize))",
    ),
    ("Table.SplitAt", "(table, count) => {Table.FirstN(table, count), Table.Skip(table, count)}"),
    ("Table.PrefixColumns", "(table, prefix) => Table.TransformColumnNames(table, each prefix & \".\" & _)"),
    ("Table.FindText", "(table, text) => Table.SelectRows(table, each #\"~HasText\"(_, text))"),
    (
        "Table.FromValue",
        "(value, optional options) =>
            let name = Record.FieldOrDefault(options, \"DefaultColumnName\") ?? \"Value\"
            in if value is table then value
               else if value is record then Record.ToTable(value)
               else Table.FromColumns({if value is list then value else {value}}, {name})",
    ),
    ("Table.FirstValue", "(table, optional default) => if Table.IsEmpty(table) then default else List.First(Table.ToRows(table){0}, default)"),
    ("Table.IsDistinct", "(table, optional by) => Table.RowCount(Table.Distinct(table, by)) = Table.RowCount(table)"),
    (
        "Table.SingleRow",
        "(table) => if Table.RowCount(table) = 1 then table{0} else error \"The table doesn't have exactly one row.\"",
    ),
    // Keys and folding help a database; they don't change the rows.
    ("Table.AddKey", "(table, columns, isPrimary) => if Table.HasColumns(table, columns) then table else Table.SelectColumns(table, columns)"),
    ("Table.StopFolding", "(table) => table"),
    // dates and times
    ("Date.ToRecord", "(date) => if date = null then null else [Year = Date.Year(date), Month = Date.Month(date), Day = Date.Day(date)]"),
    (
        "Time.ToRecord",
        "(time) => if time = null then null else [Hour = Time.Hour(time), Minute = Time.Minute(time), Second = Time.Second(time)]",
    ),
    ("DateTime.ToRecord", "(dateTime) => if dateTime = null then null else Date.ToRecord(DateTime.Date(dateTime)) & Time.ToRecord(DateTime.Time(dateTime))"),
    (
        "DateTimeZone.ToRecord",
        "(z) => if z = null then null
            else DateTime.ToRecord(z) & [ZoneHours = DateTimeZone.ZoneHours(z), ZoneMinutes = DateTimeZone.ZoneMinutes(z)]",
    ),
    (
        "Time.StartOfHour",
        "(t) => if t = null then null else t - #duration(0, 0, Time.Minute(t), Time.Second(t))",
    ),
    (
        "Time.EndOfHour",
        "(t) => if t = null then null else t + #duration(0, 0, 59 - Time.Minute(t), 59.9999999 - Time.Second(t))",
    ),
    ("Duration.FromText", "(text) => Duration.From(text)"),
    // values
    ("Value.Add", "(value1, value2) => value1 + value2"),
    ("Value.Subtract", "(value1, value2) => value1 - value2"),
    ("Value.Multiply", "(value1, value2) => value1 * value2"),
    ("Value.Divide", "(value1, value2) => value1 / value2"),
    ("Value.NullableEquals", "(value1, value2) => if value1 = null or value2 = null then null else value1 = value2"),
    // numbers
    ("Number.RandomBetween", "(bottom, top) => bottom + (top - bottom) * Number.Random()"),
    ("Number.Random", "() => #\"~Random\"(1, null){0}"),
    ("Number.Permutations", "(setSize, permutationSize) => List.Product(List.Numbers(setSize - permutationSize + 1, permutationSize)) ?? 1"),
    (
        "Number.Combinations",
        "(setSize, combinationSize) =>
            if combinationSize > setSize then 0
            else let k = List.Min({combinationSize, setSize - combinationSize})
            in Number.Round(List.Accumulate(List.Numbers(1, k), 1, (r, i) => r * (setSize - k + i) / i))",
    ),
    // text, lines and addresses
    ("Lines.ToText", "(lines, optional lineSeparator) => Text.Combine(List.Transform(lines, each _ & (lineSeparator ?? \"#(cr,lf)\")))"),
    (
        "Uri.BuildQueryString",
        "(query) => Text.Combine(List.Transform(Record.FieldNames(query), each
            Uri.EscapeDataString(_) & \"=\" & Uri.EscapeDataString(Record.Field(query, _))), \"&\")",
    ),
    ("Comparer.Equals", "(comparer, x, y) => comparer(x, y) = 0"),
    (
        "Comparer.FromCulture",
        "(culture, optional ignoreCase) => if ignoreCase = true then Comparer.OrdinalIgnoreCase else Comparer.Ordinal",
    ),
];

thread_local! {
    static PARSED: RefCell<HashMap<&'static str, MValue>> = RefCell::new(HashMap::new());
}

/// The function `name`, if it is one of these.
pub fn function(name: &str) -> Option<MValue> {
    let (name, source) = PRELUDE.iter().find(|(n, _)| *n == name)?;
    if let Some(f) = PARSED.with(|p| p.borrow().get(name).cloned()) {
        return Some(f);
    }
    let Ok(Expr::Func(def)) = super::super::parser::parse(source) else { return None };
    let f = MValue::Function(Rc::new(MFunc::Closure { def, env: None }));
    PARSED.with(|p| p.borrow_mut().insert(name, f.clone()));
    Some(f)
}
