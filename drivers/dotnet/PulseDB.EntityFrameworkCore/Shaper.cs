using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Query;
using Microsoft.EntityFrameworkCore.Storage.ValueConversion;
using PulseDB.Data;
using System.Data.Common;
using System.Linq.Expressions;
using System.Reflection;

// EF Core 10 exposes typed identity lookup through the internal tracker API.
// Keep the default shaper for unrecognized expression shapes and standalone maps.
#pragma warning disable EF1001
using Microsoft.EntityFrameworkCore.ChangeTracking.Internal;

namespace PulseDB.EntityFrameworkCore;

internal sealed class PulseQueryFactory(QueryContextDependencies dependencies,
    RelationalQueryContextDependencies relational) : IQueryContextFactory
{
    public QueryContext Create() => new PulseQueryContext(dependencies, relational);
}

internal sealed class PulseQueryContext(QueryContextDependencies dependencies,
    RelationalQueryContextDependencies relational) : RelationalQueryContext(dependencies, relational)
{
    // Called only for a tracked query, after the shaper's null test.
    public InternalEntityEntry? FindGuid(IKey key, Guid id, out bool missing)
    {
        missing = false;
        return Dependencies.StateManager.TryGetEntryTyped(key, id);
    }
}

internal sealed class ShaperFactory(ShapedQueryCompilingExpressionVisitorDependencies dependencies,
    RelationalShapedQueryCompilingExpressionVisitorDependencies relational) : IShapedQueryCompilingExpressionVisitorFactory
{
    public ShapedQueryCompilingExpressionVisitor Create(QueryCompilationContext context) =>
        new Shaper(dependencies, relational, context);
}

internal sealed class Shaper(ShapedQueryCompilingExpressionVisitorDependencies dependencies,
    RelationalShapedQueryCompilingExpressionVisitorDependencies relational, QueryCompilationContext context)
    : RelationalShapedQueryCompilingExpressionVisitor(dependencies, relational, context)
{
    protected override Expression VisitShapedQuery(ShapedQueryExpression query)
    {
        var result = base.VisitShapedQuery(query);
        return new Keys(QueryCompilationContext.QueryTrackingBehavior == QueryTrackingBehavior.TrackAll).Visit(result);
    }

    private sealed class Keys(bool tracked) : ExpressionVisitor
    {
        private static readonly MethodInfo Find = typeof(PulseQueryContext).GetMethod(nameof(PulseQueryContext.FindGuid))!;
        private static readonly MethodInfo GuidReader = typeof(Keys).GetMethod(nameof(ReadGuid))!;
        private static readonly MethodInfo NumberReader = typeof(Keys).GetMethod(nameof(ReadNumber))!;

        // Preserve the built-in converter semantics for decorated readers and
        // legacy Guid strings. Custom converters never take this branch.
        public static Guid ReadGuid(DbDataReader reader, int ordinal) =>
            reader is PulseReader pulse ? pulse.ReadGuidText(ordinal) : new Guid(reader.GetString(ordinal));

        public static double ReadNumber(DbDataReader reader, int ordinal) =>
            reader is PulseReader pulse ? pulse.ReadDoubleText(ordinal) :
            double.Parse(reader.GetString(ordinal), System.Globalization.NumberStyles.Any, System.Globalization.CultureInfo.InvariantCulture);

        protected override Expression VisitInvocation(InvocationExpression node)
        {
            if (node.Expression is MemberExpression { Member.Name: "ConvertFromProviderTyped",
                    Expression: UnaryExpression { NodeType: ExpressionType.Convert,
                        Operand: MemberExpression { Member.Name: "Converter" } } cast } &&
                node.Arguments is [MethodCallExpression { Method.Name: nameof(DbDataReader.GetString),
                    Object: { } reader, Arguments: [ConstantExpression { Value: int } ordinal] }] &&
                typeof(DbDataReader).IsAssignableFrom(reader.Type))
            {
                if (cast.Type == typeof(GuidToStringConverter) && node.Type == typeof(Guid))
                    return Expression.Call(GuidReader, reader, ordinal);
                if (cast.Type == typeof(NumberToStringConverter<double>) && node.Type == typeof(double))
                    return Expression.Call(NumberReader, reader, ordinal);
            }
            return base.VisitInvocation(node);
        }

        protected override Expression VisitMethodCall(MethodCallExpression node)
        {
            if (!tracked || node.Method.DeclaringType != typeof(QueryContext) || node.Method.Name != nameof(QueryContext.TryGetEntry)
                || node.Object is not ParameterExpression || node.Arguments is not [ConstantExpression { Value: IKey key } constant,
                    NewArrayExpression { Expressions: [var boxed] }, ConstantExpression { Value: bool fail }, var missing]
                || key.Properties.Count != 1 || key.Properties[0].ClrType != typeof(Guid))
                return base.VisitMethodCall(node);

            // Never fabricate a key for the null side of a LEFT JOIN.
            var optional = boxed as ConditionalExpression;
            if (optional != null && (fail || optional.IfTrue is not DefaultExpression { Type: var t } || t != typeof(object)
                || optional.Test is not MethodCallExpression { Method.Name: nameof(DbDataReader.IsDBNull) }))
                return base.VisitMethodCall(node);
            if ((optional?.IfFalse ?? boxed) is not UnaryExpression { NodeType: ExpressionType.Convert, Operand: var id }
                || id.Type != typeof(Guid))
                return base.VisitMethodCall(node);

            var read = Expression.Call(Expression.Convert(node.Object, typeof(PulseQueryContext)), Find, constant, Visit(id), missing);
            Expression typed = optional == null ? read : Expression.Condition(optional.Test,
                Expression.Block(Expression.Assign(missing, Expression.Constant(true)), Expression.Default(node.Type)), read);
            // An application may have replaced the query context factory.
            return Expression.Condition(Expression.TypeIs(node.Object, typeof(PulseQueryContext)), typed, base.VisitMethodCall(node));
        }
    }
}
#pragma warning restore EF1001
