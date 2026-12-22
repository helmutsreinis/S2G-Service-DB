using System.Collections;
using System.Data;
using System.Data.Common;
using System.Diagnostics.CodeAnalysis;

namespace PulseDB.Data;

public sealed class PulseParameter : DbParameter
{
    public PulseParameter() { }
    public PulseParameter(string name, object? value) => (ParameterName, Value) = (name, value);
    public override DbType DbType { get; set; } = DbType.Object;
    public override ParameterDirection Direction { get => ParameterDirection.Input; set { if (value != ParameterDirection.Input) throw new NotSupportedException("Input only"); } }
    public override bool IsNullable { get; set; }
    [AllowNull] public override string ParameterName { get; set; } = "";
    [AllowNull] public override string SourceColumn { get; set; } = "";
    public override bool SourceColumnNullMapping { get; set; }
    public override int Size { get; set; }
    public override object? Value { get; set; }
    public override void ResetDbType() => DbType = DbType.Object;
}

internal sealed class Parameters : DbParameterCollection
{
    private readonly List<PulseParameter> items = new();
    public override int Count => items.Count;
    public override object SyncRoot => ((ICollection)items).SyncRoot;
    public override int Add(object value) { items.Add((PulseParameter)value); return Count - 1; }
    public override void AddRange(Array values) { foreach (var v in values) Add(v!); }
    public override void Clear() => items.Clear();
    public override bool Contains(object value) => IndexOf(value) >= 0;
    public override bool Contains(string value) => IndexOf(value) >= 0;
    public override void CopyTo(Array array, int index) => ((ICollection)items).CopyTo(array, index);
    public override IEnumerator GetEnumerator() => items.GetEnumerator();
    public override int IndexOf(object value) => value is PulseParameter p ? items.IndexOf(p) : -1;
    public override int IndexOf(string name) => items.FindIndex(p => p.ParameterName.TrimStart('@') == name.TrimStart('@'));
    public override void Insert(int index, object value) => items.Insert(index, (PulseParameter)value);
    public override void Remove(object value) => items.Remove((PulseParameter)value);
    public override void RemoveAt(int index) => items.RemoveAt(index);
    public override void RemoveAt(string name) => RemoveAt(IndexOf(name));
    protected override DbParameter GetParameter(int index) => items[index];
    protected override DbParameter GetParameter(string name) => GetParameter(IndexOf(name));
    protected override void SetParameter(int index, DbParameter value) => items[index] = (PulseParameter)value;
    protected override void SetParameter(string name, DbParameter value) => SetParameter(IndexOf(name), value);
    internal Dictionary<string, object?> Bind()
    {
        var result = new Dictionary<string, object?>(items.Count);
        foreach (var p in items)
        {
            var name = p.ParameterName.TrimStart('@');
            if (name.Length == 0 || !result.TryAdd(name, p.Value is DBNull ? null : p.Value))
                throw new ArgumentException("Expected unique named parameters");
        }
        return result;
    }
}
