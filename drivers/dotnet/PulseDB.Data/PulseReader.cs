using System.Collections;
using System.Runtime.CompilerServices;
using PulseDB.Client;
using System.Data;
using System.Data.Common;
using System.Globalization;
using System.Text.Json;

namespace PulseDB.Data;

/// <summary>A buffered, forward-only reader over one native reply.</summary>
public sealed class PulseReader : DbDataReader
{
    private readonly JsonElement[] rows;
    private readonly ReaderProjection owner;
    private string[]? names;
    private string[] Columns => names ??= rows[0].EnumerateObject().Select(p => p.Name).ToArray();
    private readonly JsonElement[]? cells;
    // Only immutable strings are cached, and only while a cell is unchanged.
    private readonly string?[]? decoded;
    private readonly PulseConnection? close;
    private Guid[]? keys;
    private ulong validKeys;
    private double[]? numbers;
    private ulong validNumbers;
    private bool closed;
    private int index = -1;

    internal PulseReader(JsonElement result, CommandBehavior behavior, PulseConnection connection, ReaderProjection projection)
    {
        owner = projection;
        if (behavior.HasFlag(CommandBehavior.CloseConnection)) close = connection;
        RecordsAffected = PulseCommand.Affected(result);
        int count = result.ValueKind == JsonValueKind.Array ? result.GetArrayLength() : 0;
        if (count == 0)
        {
            rows = [];
            names = [];
            return;
        }
        if (projection.Names is { } layout)
        {
            decoded = new string?[layout.Length];
            names = layout;
            cells = new JsonElement[layout.Length];
            rows = behavior.HasFlag(CommandBehavior.SingleRow) ? [result[0]] : projection.Rows!;
            return;
        }
        // EF reads projections by ordinal. A single row needs no shape
        // comparison or UTF-8 field name decoding unless metadata is requested.
        if (count == 1 || behavior.HasFlag(CommandBehavior.SingleRow))
        {
            rows = [result[0]];
            cells = new JsonElement[rows[0].GetPropertyCount()];
            return;
        }
        rows = result.EnumerateArray().ToArray();

        // A SQL projection normally has the same field order in every row.
        // Validate that shape before using ordinal reads. A sparse document
        // still exposes the union of names, in first-seen order.
        var columns = Columns;
        for (int i = 1; i < rows.Length; i++)
        {
            int ordinal = 0;
            foreach (var field in rows[i].EnumerateObject())
            {
                if (ordinal >= columns.Length || !field.NameEquals(columns[ordinal]))
                {
                    names = UnionColumns(i);
                    return;
                }
                ordinal++;
            }
            if (ordinal != columns.Length)
            {
                names = UnionColumns(i);
                return;
            }
        }
        // Reuse a single row of element handles. EF commonly reads each
        // cell twice (IsDBNull, then a typed getter).
        if (columns.Length >= 4) cells = new JsonElement[columns.Length];
    }

    private string[] UnionColumns(int start)
    {
        var names = new List<string>(Columns);
        var seen = new HashSet<string>(Columns, StringComparer.Ordinal);
        for (int i = start; i < rows.Length; i++)
        foreach (var field in rows[i].EnumerateObject())
        {
            var name = field.Name;
            if (seen.Add(name)) names.Add(name);
        }
        return names.ToArray();
    }
    public override int RecordsAffected { get; }
    public override int Depth => 0;
    public override int FieldCount => cells?.Length ?? Columns.Length;
    public override bool HasRows => rows.Length != 0;
    public override bool IsClosed => closed;
    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    public override bool Read()
    {
        ObjectDisposedException.ThrowIf(closed, this);
        if (index < rows.Length) index++;
        if (index >= rows.Length) return false;
        if (cells != null)
        {
            if (decoded != null)
            {
                // The wire verified every mask and row length before the first Read.
                var values = rows[index].EnumerateArray();
                values.MoveNext();
                ulong reused = values.Current.GetUInt64();
                validKeys &= reused;
                validNumbers &= reused;
                // Skip runs of unchanged parent columns in one step.
                int i = 0;
                while (values.MoveNext())
                {
                    int skip = System.Numerics.BitOperations.TrailingZeroCount(~reused);
                    i += skip;
                    reused = skip >= 63 ? 0 : reused >> (skip + 1);
                    cells[i] = values.Current;
                    decoded[i++] = null;
                }
            }
            else
            {
                int ordinal = 0;
                foreach (var field in rows[index].EnumerateObject()) cells[ordinal++] = field.Value;
            }
        }
        return true;
    }
    public override bool NextResult() { index = rows.Length; return false; }
    public override void Close() { if (!closed) { closed = true; owner.Dispose(); close?.Close(); } }
    public override IEnumerator GetEnumerator() => new DbEnumerator(this, false);
    public override object this[int ordinal] => GetValue(ordinal);
    public override object this[string name] => GetValue(GetOrdinal(name));
    public override string GetName(int ordinal) => Columns[ordinal];
    public override int GetOrdinal(string name)
    {
        var columns = Columns;
        int i = Array.IndexOf(columns, name);
        if (i < 0) i = Array.FindIndex(columns, c => string.Equals(c, name, StringComparison.OrdinalIgnoreCase));
        return i >= 0 ? i : throw new IndexOutOfRangeException(name);
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private JsonElement Cell(int ordinal)
    {
        if (closed || index < 0 || index >= rows.Length) throw new InvalidOperationException("Reader is not positioned on a row");
        if (cells != null) return cells[ordinal];
        return rows[index].TryGetProperty(Columns[ordinal], out var value) ? value : default;
    }
    private static object ConvertCell(JsonElement v) => v.ValueKind switch
    {
        JsonValueKind.Null or JsonValueKind.Undefined => DBNull.Value,
        JsonValueKind.String => v.GetString()!,
        JsonValueKind.True or JsonValueKind.False => v.GetBoolean(),
        JsonValueKind.Number when v.TryGetInt64(out long n) => n,
        JsonValueKind.Number when v.TryGetDecimal(out decimal d) => d,
        // Nested JSON and large numbers may escape the reader lifetime.
        _ => v.Clone()
    };
    public override T GetFieldValue<T>(int ordinal)
    {
        if (typeof(T) == typeof(object) || typeof(T) == typeof(DBNull)) return (T)GetValue(ordinal);
        return Cell(ordinal).Deserialize<T>()!;
    }
    public override object GetValue(int ordinal) => ConvertCell(Cell(ordinal));
    public override int GetValues(object[] values)
    {
        int count = Math.Min(values.Length, FieldCount);
        for (int i = 0; i < count; i++) values[i] = GetValue(i);
        return count;
    }
    public override bool IsDBNull(int ordinal) => Cell(ordinal).ValueKind is JsonValueKind.Null or JsonValueKind.Undefined;
    public override Type GetFieldType(int ordinal)
    {
        Type? type = null;
        foreach (var row in rows)
        {
            JsonElement v;
            if (decoded != null)
            {
                // A reused value has already participated in type inference.
                ulong reused = row[0].GetUInt64();
                if (ordinal < 64 && (reused & (1UL << ordinal)) != 0) continue;
                ulong before = ordinal >= 64 ? reused : reused & ((1UL << ordinal) - 1);
                v = row[1 + ordinal - System.Numerics.BitOperations.PopCount(before)];
            }
            else if (!row.TryGetProperty(Columns[ordinal], out v)) continue;
            if (v.ValueKind == JsonValueKind.Null) continue;
            var next = ConvertCell(v).GetType();
            if (type == null || type == next) type = next;
            else if ((type == typeof(long) || type == typeof(decimal)) && (next == typeof(long) || next == typeof(decimal))) type = typeof(decimal);
            else return typeof(object);
        }
        return type ?? typeof(object);
    }
    public override string GetDataTypeName(int ordinal) => GetFieldType(ordinal).Name;
    public override DataTable GetSchemaTable()
    {
        // Use the framework's schema layout, including ColumnSize and
        // provider fields that DataTable.Load expects even on a read-only result.
        using var shape = new DataTable("Result") { Locale = CultureInfo.InvariantCulture };
        for (int i = 0; i < FieldCount; i++) shape.Columns.Add(Columns[i], GetFieldType(i));
        using var reader = shape.CreateDataReader();
        return reader.GetSchemaTable();
    }
    public override bool GetBoolean(int i) => Cell(i).GetBoolean();
    public override byte GetByte(int i) => Cell(i).GetByte();
    public override short GetInt16(int i) => Cell(i).GetInt16();
    public override int GetInt32(int i) => Cell(i).GetInt32();
    public override long GetInt64(int i) => Cell(i).GetInt64();
    public override float GetFloat(int i) => Cell(i).GetSingle();
    public override double GetDouble(int i) => Cell(i).GetDouble();
    public override decimal GetDecimal(int i) => Cell(i).GetDecimal();
    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    public override string GetString(int i)
    {
        var cell = Cell(i);
        if (decoded == null) return cell.GetString() ?? throw new InvalidCastException();
        return decoded[i] ??= cell.GetString() ?? throw new InvalidCastException();
    }
    // The EF text converter also accepts noncanonical Guid formats.
    // Reuse a parsed key only where the server explicitly reused the cell.
    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    internal Guid ReadGuidText(int i)
    {
        var cell = Cell(i);
        var bit = decoded != null && i < 64 ? 1UL << i : 0;
        if ((validKeys & bit) != 0) return keys![i];
        var value = cell.TryGetGuid(out var guid) ? guid : new Guid(GetString(i));
        if (bit != 0)
        {
            keys ??= new Guid[Math.Min(64, FieldCount)];
            keys[i] = value;
            validKeys |= bit;
        }
        return value;
    }
    internal double ReadDoubleText(int i)
    {
        if (decoded == null || (uint)i >= 64)
            return double.Parse(GetString(i), NumberStyles.Any, CultureInfo.InvariantCulture);
        var bit = 1UL << i;
        if ((validNumbers & bit) != 0)
        {
            _ = Cell(i); // Check position even on a cache hit.
            return numbers![i];
        }
        var value = double.Parse(GetString(i), NumberStyles.Any, CultureInfo.InvariantCulture);
        numbers ??= new double[Math.Min(64, FieldCount)];
        numbers[i] = value;
        validNumbers |= bit;
        return value;
    }
    public override Guid GetGuid(int i) => Cell(i).GetGuid();
    public override DateTime GetDateTime(int i) => Cell(i).GetDateTime();
    public override char GetChar(int i) => char.Parse(GetString(i));
    public override long GetBytes(int i, long offset, byte[]? buffer, int start, int length) =>
        Copy(Cell(i).GetBytesFromBase64(), offset, buffer, start, length);
    public override long GetChars(int i, long offset, char[]? buffer, int start, int length) =>
        Copy(GetString(i).ToCharArray(), offset, buffer, start, length);
    private static long Copy<T>(T[] data, long offset, T[]? buffer, int start, int length)
    {
        if (buffer == null) return data.Length;
        ArgumentOutOfRangeException.ThrowIfNegative(offset);
        if (offset >= data.Length) return 0;
        int n = Math.Min(length, data.Length - (int)offset);
        Array.Copy(data, (int)offset, buffer, start, n);
        return n;
    }
}
