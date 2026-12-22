using Microsoft.EntityFrameworkCore.Query;
using Microsoft.EntityFrameworkCore.Query.SqlExpressions;
using Microsoft.EntityFrameworkCore.Storage;
using System.Linq.Expressions;
using System.Text;
using System.Data.Common;
using Microsoft.EntityFrameworkCore.Metadata;
using PulseDB.Data;

namespace PulseDB.EntityFrameworkCore;

internal sealed class Identifiers(RelationalSqlGenerationHelperDependencies dependencies) : RelationalSqlGenerationHelper(dependencies)
{
    internal static string Name(string name)
    {
        if (string.IsNullOrEmpty(name) || char.IsAsciiDigit(name[0]) || name.Any(c => !char.IsAsciiLetterOrDigit(c) && c != '_'))
            throw new NotSupportedException("Expected a simple PulseDB identifier");
        return name.ToLowerInvariant();
    }
    internal static string Table(string name, string? schema) =>
        Name(schema ?? throw new NotSupportedException("Specify the PulseDB database via ToTable(table, database)")) + "." + Name(name);

    public override string DelimitIdentifier(string identifier) => Name(identifier);
    public override void DelimitIdentifier(StringBuilder builder, string identifier) => builder.Append(Name(identifier));
}

// EF can cache a parameterized template only when its bounds are checked
// at execution time. Never capture the first invocation's Take value.
internal sealed class QueryBinding(string? limit, bool setWrite = false) : IRelationalParameter
{
    public string InvariantName => "$pulse_query";
    public void AddDbParameter(DbCommand command, object? value)
    {
        if (limit != null && value is not (int and >= 1 and <= 10000))
            throw new NotSupportedException("PulseDB Take must be between 1 and 10000");
        if (setWrite) ((PulseCommand)command).PrepareSetOnExecute = true;
        else ((PulseCommand)command).PrepareOnExecute = true;
    }
    public void AddDbParameter(DbCommand command, IReadOnlyDictionary<string, object?>? values) =>
        AddDbParameter(command, limit == null ? null : values![limit]);
}

internal sealed class GeneratorFactory(QuerySqlGeneratorDependencies dependencies) : IQuerySqlGeneratorFactory
{
    public QuerySqlGenerator Create() => new Generator(dependencies);
}

// This parameter configures each command, including cached templates. One extra
// row detects overflow before EF can materialize a partially loaded collection.
internal sealed class ResultGuard : IRelationalParameter
{
    public string InvariantName => "$pulse_limit";
    public void AddDbParameter(DbCommand command, object? value) => ((PulseCommand)command).MaximumRows = 9999;
    public void AddDbParameter(DbCommand command, IReadOnlyDictionary<string, object?>? values) => ((PulseCommand)command).MaximumRows = 9999;
}

internal sealed class Generator(QuerySqlGeneratorDependencies dependencies) : QuerySqlGenerator(dependencies)
{
    protected override void GenerateRootCommand(Expression expression)
    {
        switch (expression)
        {
            case UpdateExpression update when update.Tags.Count == 0:
                Mutation(update.Table, update.SelectExpression, update.ColumnValueSetters);
                break;
            case DeleteExpression delete when delete.Tags.Count == 0:
                Mutation(delete.Table, delete.SelectExpression, null);
                break;
            case SelectExpression select:
                var limit = select.Limit ?? (select.Tables.FirstOrDefault() as SelectExpression)?.Limit;
                if (limit is not (null or SqlParameterExpression or SqlConstantExpression { Value: int and >= 1 and <= 10000 }))
                    throw new NotSupportedException("PulseDB Take must be between 1 and 10000");
                Sql.AddParameter(new QueryBinding((limit as SqlParameterExpression)?.Name));
                base.GenerateRootCommand(expression);
                break;
            default:
                throw new NotSupportedException("Unsupported PulseDB command");
        }
    }

    private void Mutation(TableExpression table, SelectExpression select, IReadOnlyList<ColumnValueSetter>? setters)
    {
        if (select.Tables is not [TableExpression source] || source.Alias != table.Alias ||
            select.Offset != null || select.Limit != null || select.IsDistinct || select.Orderings.Count > 0 ||
            select.GroupBy.Count != 0 || select.Having != null || select.Tags.Count != 0)
            throw new NotSupportedException("Set writes require a single table with an optional filter");
        Sql.AddParameter(new QueryBinding(null, setWrite: true));
        Sql.Append(setters == null ? "DELETE FROM " : "UPDATE ");
        Source(table);
        if (setters != null)
        {
            for (int i = 0; i < setters.Count; i++)
            {
                var setter = setters[i];
                Sql.Append(i == 0 ? " SET " : ", ").Append(Identifiers.Name(setter.Column.Name)).Append(" = ");
                var value = setter.Value;
                if (value is SqlBinaryExpression { OperatorType: ExpressionType.Add, Left: ColumnExpression column } plus &&
                    column.Name == setter.Column.Name && column.TableAlias == table.Alias &&
                    (column.Type == typeof(int) || column.Type == typeof(long)))
                {
                    Visit(column);
                    Sql.Append(" + ");
                    value = plus.Right;
                }
                if (value is not (SqlConstantExpression or SqlParameterExpression))
                    throw new NotSupportedException("Assign a value or add an integer to the same column");
                Visit(value);
            }
        }
        if (select.Predicate == null) Sql.Append(" ALL");
        else
        {
            Sql.Append(" WHERE ");
            Visit(select.Predicate);
        }
    }

    protected override Expression VisitSelect(SelectExpression select)
    {
        if (select.Tables.Count == 0 && select.Projection is [{ Expression: ExistsExpression exists }] &&
            select.Predicate == null && select.Offset == null && select.Limit == null && select.Tags.Count == 0)
            return GenerateSelect(exists.Subquery, true);
        return GenerateSelect(select, false);
    }

    private static bool CountsSet(SelectExpression select) =>
        select.Projection is [{ Expression: SqlFunctionExpression { Name: "COUNT", Arguments: [SqlFragmentExpression { Sql: "*" }] } }] &&
        select.Predicate == null && select.Having == null && select.GroupBy.Count == 0 &&
        select.Orderings.Count == 0 && select.Offset == null && select.Limit == null && select.Tags.Count == 0;

    private Expression GenerateSelect(SelectExpression select, bool any, bool membership = false)
    {
        if (!any && !membership && CountsSet(select) &&
            select.Tables is [SelectExpression { IsDistinct: true, Limit: null, Offset: null, Orderings.Count: 0 } distinct])
        {
            Sql.Append("SELECT COUNT(*) AS p00000 FROM (");
            GenerateSelect(distinct, false, true);
            Sql.Append(") AS counted");
            return select;
        }
        if (select.Tables is [SetOperationBase union]) return SetQuery(select, union, any, membership);
        if (select.IsDistinct && (any || select.GroupBy.Count != 0 || select.Projection.Any(p => p.Expression is not ColumnExpression)))
            throw new NotSupportedException("Distinct requires projected columns");
        if (select.Tables.Count == 0 ||
            select.Tags.Count != 0)
            throw new NotSupportedException("Unsupported projection, Distinct or tags");
        if (any && (select.Limit != null || select.Offset != null || select.Orderings.Count > 0))
            throw new NotSupportedException("Apply Any directly to a filtered set");
        if (select.Offset != null && select.Orderings.Count == 0)
            throw new NotSupportedException("Order results before Skip");
        var root = select.Tables[0] as SelectExpression;
        var source = root == null ? select.Tables[0] : root.Tables.Count == 1 ? root.Tables[0] : null;
        if (source is not TableExpression table)
            throw new NotSupportedException("Expected a table source");
        if (root != null && (select.Tables.Count < 2 || root.Limit == null || (root.Offset != null && root.Orderings.Count == 0) ||
            root.IsDistinct || root.GroupBy.Count != 0 || root.Having != null || root.Tags.Count != 0 ||
            root.Projection.Any(p => p.Expression is not ColumnExpression c || c.Name != p.Alias)))
            throw new NotSupportedException("Unsupported derived table");
        bool scalarAggregate = select.GroupBy.Count == 0 && select.Projection.Count == 1 &&
            select.Projection[0].Expression is SqlFunctionExpression;
        if (!any && select.Projection.Count == 0)
            throw new NotSupportedException("Expected a column projection");

        var sources = ExpandCollections(select);
        Sql.Append(select.IsDistinct ? "SELECT DISTINCT " : "SELECT ");
        if (any) Sql.Append("HAS_ROWS(*) AS p00000");
        for (int i = 0; !any && i < select.Projection.Count; i++)
        {
            if (i > 0) Sql.Append(", ");
            if (select.Projection[i].Expression is ColumnExpression column) Visit(sources.Resolve(column));
            else Aggregate(select.Projection[i].Expression);
            // PulseDB serializes row objects in key order. EF reads by ordinal.
            Sql.Append($" AS p{i:D5}");
        }
        var filters = new List<SqlBinaryExpression>();
        if (select.Having != null)
        {
            if (select.GroupBy.Count == 0 || any || membership)
                throw new NotSupportedException("HAVING requires a grouped result");
            GroupFilters(select.Having, filters);
            // These trailing aliases follow all pNNNNN ordinals in the wire response.
            // EF can filter on aggregates that are absent from its projection.
            for (int i = 0; i < filters.Count; i++)
            {
                Sql.Append(", ");
                if (filters[i].Left is ColumnExpression column) Visit(column);
                else Aggregate(filters[i].Left);
                Sql.Append($" AS z{i:D5}");
            }
        }
        Sql.Append(" FROM ");
        Source(table, root?.Alias);
        foreach (var (other, link) in sources.Joins)
        {
            Sql.Append(link is InnerJoinExpression ? " INNER JOIN " : " LEFT JOIN ");
            Source(other);
            Sql.Append(" ON ");
            Join(link.JoinPredicate, sources);
        }
        if (root != null)
        {
            // EF pushes Take/Single below a collection join. Restrict the root
            // key set in the same snapshot, then return every matching child.
            if (table.Table is not ITable { PrimaryKey.Columns: [var pk] } ||
                root.Orderings.Any(o => o.Expression is not ColumnExpression col || col.Name != pk.Name))
                throw new NotSupportedException("Order a limited collection Include by its single primary key");
            var key = Identifiers.Name(pk.Name);
            Sql.Append(" WHERE ").Append(Identifiers.Name(root.Alias!)).Append(".").Append(key);
            // First/Single on a primary key can select at most one parent.
            // Apply the predicate to the joined source without limiting its children.
            if (root.Offset == null && root.Limit is SqlConstantExpression { Value: 1 or 2 } &&
                root.Predicate is SqlBinaryExpression { OperatorType: ExpressionType.Equal,
                    Left: ColumnExpression column, Right: SqlParameterExpression or SqlConstantExpression } eq &&
                column.TableAlias == table.Alias && column.Name == pk.Name)
            {
                Sql.Append(" = ");
                Visit(eq.Right);
            }
            else
            {
                Sql.Append(" IN (SELECT ").Append(key).Append(" AS rootkey FROM ");
                Source(table);
                if (root.Predicate != null)
                {
                    Sql.Append(" WHERE ");
                    Visit(root.Predicate);
                }
                if (root.Orderings.Count > 0) Sql.Append(root.Orderings[0].IsAscending ? " ORDER BY rootkey ASC" : " ORDER BY rootkey DESC");
                Sql.Append(" LIMIT ");
                Visit(root.Limit);
                Offset(root);
                Sql.Append(")");
            }
        }
        if (select.Predicate != null)
        {
            Sql.Append(root == null ? " WHERE (" : " AND (");
            Visit(select.Predicate);
            Sql.Append(")");
        }
        for (int i = 0; i < select.GroupBy.Count; i++)
        {
            if (select.GroupBy[i] is not ColumnExpression column)
                throw new NotSupportedException("Group by mapped columns");
            Sql.Append(i == 0 ? " GROUP BY " : ", ");
            Visit(column);
        }
        for (int i = 0; i < filters.Count; i++)
        {
            Sql.Append(i == 0 ? " HAVING " : " AND ");
            Having(filters[i], i);
        }
        return Tail(select, scalarAggregate, any, membership);
    }

    private Expression SetQuery(SelectExpression select, SetOperationBase union, bool any, bool membership)
    {
        bool count = CountsSet(select);
        if (any || membership || select.Predicate != null || select.GroupBy.Count != 0 || select.Having != null ||
            select.Tags.Count != 0 || select.Offset != null && select.Orderings.Count == 0 ||
            !count && (select.Projection.Count != union.Source1.Projection.Count ||
            select.Projection.Where((p, i) => p.Expression is not ColumnExpression c ||
                c.TableAlias != union.Alias || c.Name != union.Source1.Projection[i].Alias).Any()))
            throw new NotSupportedException("Project matching columns before a set operation");
        foreach (var branch in new[] { union.Source1, union.Source2 })
        {
            if (branch.Tables is not [TableExpression] || branch.Limit != null || branch.Offset != null ||
                branch.GroupBy.Count != 0 || branch.Having != null || branch.Orderings.Count != 0 ||
                branch.Projection.Any(p => p.Expression is not ColumnExpression))
                throw new NotSupportedException("Expected two simple table projections");
        }
        if (count) Sql.Append("SELECT COUNT(*) AS p00000 FROM (");
        GenerateSelect(union.Source1, false, true);
        Sql.Append(union switch
        {
            UnionExpression => union.IsDistinct || select.IsDistinct ? " UNION " : " UNION ALL ",
            IntersectExpression { IsDistinct: true } => " INTERSECT ",
            ExceptExpression { IsDistinct: true } => " EXCEPT ",
            _ => throw new NotSupportedException("Unsupported set operation")
        });
        GenerateSelect(union.Source2, false, true);
        if (!count) return Tail(select, false, false, false);
        Sql.Append(") AS counted");
        return select;
    }

    private Expression Tail(SelectExpression select, bool scalarAggregate, bool any, bool membership)
    {
        for (int i = 0; i < select.Orderings.Count; i++)
        {
            var order = select.Orderings[i];
            int ordinal = select.Projection.ToList().FindIndex(p => p.Expression.Equals(order.Expression));
            if (ordinal < 0) throw new NotSupportedException("Project the ordering column");
            Sql.Append(i == 0 ? " ORDER BY " : ", ").Append($"p{ordinal:D5}").Append(order.IsAscending ? " ASC" : " DESC");
        }
        if (select.Limit != null)
        {
            Sql.Append(" LIMIT ");
            Visit(select.Limit);
        }
        else if (!scalarAggregate && !any && !membership)
        {
            Sql.Append(" LIMIT 10000");
            Sql.AddParameter(new ResultGuard());
        }
        Offset(select);
        return select;
    }

    private static void GroupFilters(SqlExpression expression, List<SqlBinaryExpression> terms)
    {
        if (expression is SqlBinaryExpression { OperatorType: ExpressionType.AndAlso } and)
        {
            GroupFilters(and.Left, terms);
            GroupFilters(and.Right, terms);
        }
        else if (terms.Count < 16 && expression is SqlBinaryExpression { Right: SqlParameterExpression or SqlConstantExpression } comparison)
            terms.Add(comparison);
        else throw new NotSupportedException("Use up to 16 grouped comparisons with constants or parameters");
    }

    private void Having(SqlBinaryExpression comparison, int index)
    {
        Sql.Append($"z{index:D5} ").Append(comparison.OperatorType switch
        {
            ExpressionType.Equal => "= ", ExpressionType.NotEqual => "<> ",
            ExpressionType.GreaterThan => "> ", ExpressionType.GreaterThanOrEqual => ">= ",
            ExpressionType.LessThan => "< ", ExpressionType.LessThanOrEqual => "<= ",
            _ => throw new NotSupportedException("Expected a group comparison")
        });
        Visit(comparison.Right);
    }

    protected override void GenerateIn(InExpression expression, bool negated)
    {
        if (expression.Subquery is not { } inner) { base.GenerateIn(expression, negated); return; }
        if (negated) throw new NotSupportedException("Negated membership subquery");
        if (expression.Item is not ColumnExpression || inner.Projection is not [{ Expression: ColumnExpression }] ||
            inner.Limit != null || inner.Offset != null || inner.Tables is not [TableExpression])
            throw new NotSupportedException("Use one projected column for a membership subquery");
        Visit(expression.Item);
        Sql.Append(" IN (");
        GenerateSelect(inner, false, true);
        Sql.Append(")");
    }

    protected override void GenerateExists(ExistsExpression expression, bool negate)
    {
        var query = expression.Subquery;
        if (query.Tables is not [TableExpression table] || query.Limit != null || query.Offset != null ||
            query.GroupBy.Count != 0 || query.Having != null || query.Tags.Count != 0 ||
            query.Predicate is not SqlBinaryExpression { OperatorType: ExpressionType.Equal,
                Left: ColumnExpression left, Right: ColumnExpression right } ||
            (left.TableAlias == table.Alias) == (right.TableAlias == table.Alias))
            throw new NotSupportedException("Correlate Any through one indexed equality");
        var (inner, outer) = left.TableAlias == table.Alias ? (left, right) : (right, left);
        Sql.Append(negate ? "NOT EXISTS (SELECT 1 FROM " : "EXISTS (SELECT 1 FROM ");
        Source(table);
        Sql.Append(" WHERE ");
        Visit(inner);
        Sql.Append(" = ");
        Visit(outer);
        Sql.Append(")");
    }

    private void Aggregate(SqlExpression expression)
    {
        // EF translates Sum to COALESCE(SUM(...), 0), including empty sets.
        bool zero = expression is SqlFunctionExpression { Name: "COALESCE", Arguments:
            [SqlFunctionExpression { Name: "SUM" }, SqlConstantExpression { Value: 0 or 0L or 0m or 0d }] };
        if (zero) expression = ((SqlFunctionExpression)expression).Arguments![0];
        if (expression is not SqlFunctionExpression { Name: "COUNT" or "MIN" or "MAX" or "SUM" or "AVG" or "VAR_POP" or "STDDEV_POP" or "BOOL_AND" or "BOOL_OR", Arguments: [var arg] } fn)
            throw new NotSupportedException("Expected a mapped column or aggregate");
        Sql.Append(zero ? "SUM_ZERO" : fn.Name).Append("(");
        if (fn.Name == "COUNT" && arg is SqlFragmentExpression { Sql: "*" }) Sql.Append("*");
        else
        {
            if (fn.Name == "COUNT" && arg is DistinctExpression { Operand: ColumnExpression distinct })
            {
                Sql.Append("DISTINCT ");
                arg = distinct;
            }
            if (fn.Name == "AVG" && arg is SqlUnaryExpression { OperatorType: ExpressionType.Convert, Type: var type } cast &&
                type == typeof(double)) arg = cast.Operand;
            if (arg is not ColumnExpression column) throw new NotSupportedException("Aggregate a mapped column");
            Visit(column);
        }
        Sql.Append(")");
    }

    private void Offset(SelectExpression select)
    {
        if (select.Offset == null) return;
        Sql.Append(" OFFSET ");
        Visit(select.Offset);
    }

    private void Source(TableExpression table, string? alias = null) => Sql.Append(Identifiers.Table(table.Name, table.Schema))
        .Append(" AS ").Append(Identifiers.Name(alias ?? table.Alias!));

    private sealed class CollectionSources
    {
        internal readonly List<(TableExpression Table, PredicateJoinExpressionBase Join)> Joins = [];
        internal readonly Dictionary<string, Dictionary<string, ColumnExpression>> Projections = new();

        internal ColumnExpression Resolve(ColumnExpression column) =>
            !Projections.TryGetValue(column.TableAlias, out var fields) ? column :
            fields.TryGetValue(column.Name, out var mapped) ? mapped :
            throw new NotSupportedException("Unknown derived column");
    }

    // EF groups nested collection Includes as a LEFT JOIN to a derived table.
    // Flatten only unfiltered chains of left equality joins whose outer link
    // targets the chain's first table. Filters, inner joins and paging inside
    // that chain would change the null-extension semantics.
    private static CollectionSources ExpandCollections(SelectExpression select)
    {
        var result = new CollectionSources();
        var aliases = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { select.Tables[0].Alias! };
        void Reserve(string alias)
        {
            if (!aliases.Add(alias)) throw new NotSupportedException("Ambiguous collection alias");
        }
        foreach (var join in select.Tables.Skip(1))
        {
            if (join is not PredicateJoinExpressionBase link || join is not (InnerJoinExpression or LeftJoinExpression))
                throw new NotSupportedException("Expected an inner or left join");
            if (link.Table is TableExpression table)
            {
                Reserve(table.Alias!);
                result.Joins.Add((table, link));
                continue;
            }
            if (link is not LeftJoinExpression || link.Table is not SelectExpression child ||
                child.Tables.Count == 0 || child.Tables[0] is not TableExpression parent ||
                child.Predicate != null || child.Limit != null || child.Offset != null ||
                child.IsDistinct || child.GroupBy.Count != 0 || child.Having != null ||
                child.Orderings.Count != 0 || child.Tags.Count != 0 ||
                select.Predicate != null || select.GroupBy.Count != 0 || select.Having != null ||
                select.Projection.Any(p => p.Expression is not ColumnExpression))
                throw new NotSupportedException("Unsupported derived collection");
            Reserve(child.Alias!);
            Reserve(parent.Alias!);
            var local = new HashSet<string> { parent.Alias! };
            result.Joins.Add((parent, link));
            foreach (var nested in child.Tables.Skip(1))
            {
                if (nested is not LeftJoinExpression { Table: TableExpression next } edge)
                    throw new NotSupportedException("Nested collection requires left joins");
                Reserve(next.Alias!);
                CheckEdge(edge.JoinPredicate, next.Alias!, local.Contains);
                local.Add(next.Alias!);
                result.Joins.Add((next, edge));
            }
            var fields = new Dictionary<string, ColumnExpression>();
            foreach (var p in child.Projection)
            {
                if (p.Expression is not ColumnExpression c || !local.Contains(c.TableAlias) || !fields.TryAdd(p.Alias, c))
                    throw new NotSupportedException("Expected unambiguous collection columns");
            }
            result.Projections.Add(child.Alias!, fields);
            CheckEdge(link.JoinPredicate, child.Alias!, a => !local.Contains(a), fields, parent.Alias!);
        }
        return result;
    }

    private static void CheckEdge(SqlExpression expression, string target, Func<string, bool> source,
        Dictionary<string, ColumnExpression>? fields = null, string? parent = null)
    {
        if (expression is SqlBinaryExpression { OperatorType: ExpressionType.AndAlso } and)
        {
            CheckEdge(and.Left, target, source, fields, parent);
            CheckEdge(and.Right, target, source, fields, parent);
            return;
        }
        if (expression is SqlBinaryExpression { OperatorType: ExpressionType.Equal,
            Left: ColumnExpression l, Right: ColumnExpression r })
        {
            if (l.TableAlias == target) (l, r) = (r, l);
            if (r.TableAlias == target && l.TableAlias != target && source(l.TableAlias) &&
                (fields == null || fields.TryGetValue(r.Name, out var mapped) && mapped.TableAlias == parent)) return;
        }
        throw new NotSupportedException("Expected an equality to the collection root");
    }

    private void Join(SqlExpression predicate, CollectionSources sources)
    {
        if (predicate is SqlBinaryExpression { OperatorType: ExpressionType.AndAlso } andAlso)
        {
            Join(andAlso.Left, sources);
            Sql.Append(" AND ");
            Join(andAlso.Right, sources);
        }
        else if (predicate is SqlBinaryExpression { OperatorType: ExpressionType.Equal,
            Left: ColumnExpression left, Right: ColumnExpression right })
        {
            Visit(sources.Resolve(left));
            Sql.Append(" = ");
            Visit(sources.Resolve(right));
        }
        else throw new NotSupportedException("Expected equality between join columns");
    }

    protected override Expression VisitColumn(ColumnExpression column)
    {
        Sql.Append(Identifiers.Name(column.TableAlias)).Append(".").Append(Identifiers.Name(column.Name));
        return column;
    }

    protected override Expression VisitSqlConstant(SqlConstantExpression constant)
    {
        if (constant.Value is bool flag) Sql.Append(flag ? "true" : "false");
        else return base.VisitSqlConstant(constant);
        return constant;
    }
}
