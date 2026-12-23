import React, { useEffect, useRef, useLayoutEffect } from "react";
import { EditorState, Compartment } from "@codemirror/state";
import {
  EditorView,
  keymap,
  lineNumbers,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
} from "@codemirror/view";
import {
  history,
  defaultKeymap,
  historyKeymap,
  indentWithTab,
} from "@codemirror/commands";
import {
  highlightSelectionMatches,
  searchKeymap,
  openSearchPanel,
} from "@codemirror/search";
import {
  autocompletion,
  completionKeymap,
  closeBrackets,
  closeBracketsKeymap,
} from "@codemirror/autocomplete";
import {
  syntaxHighlighting,
  HighlightStyle,
  bracketMatching,
  indentOnInput,
} from "@codemirror/language";
import { sql } from "@codemirror/lang-sql";
import { tags } from "@lezer/highlight";

const colors = HighlightStyle.define([
  { tag: [tags.keyword, tags.operatorKeyword], color: "var(--violet,#c8a4ff)" },
  { tag: [tags.string, tags.regexp], color: "var(--teal, #91e6bb)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--amber, #ffc77e)" },
  {
    tag: [tags.typeName, tags.function(tags.name)],
    color: "var(--blue, #79c6ff)",
  },
  { tag: [tags.operator, tags.punctuation], color: "var(--blue, #8fc5e4)" },
  {
    tag: tags.comment,
    color: "var(--secondary, #7991a2)",
    fontStyle: "italic",
  },
]);
function language(tables: string[], table: string, fields: string[]) {
  const schema: Record<string, Record<string, string[]>> = Object.create(null);
  for (const name of tables) {
    const [db, t] = name.split(".");
    schema[db] ??= Object.create(null);
    schema[db][t] = name === table ? fields : [];
  }
  return sql({
    schema,
    defaultTable: table || undefined,
    upperCaseKeywords: true,
  });
}
export type EditorHandle = {
  selection: () => string;
  find: () => void;
  focus: () => void;
};
type Props = {
  initial: string;
  tables: string[];
  table: string;
  fields: string[];
  change: (text: string) => void;
  run: () => void;
  cursor: (s: string) => void;
  active: boolean;
};
export const Editor = React.forwardRef<EditorHandle, Props>(
  function Editor(props, ref) {
    const host = useRef<HTMLDivElement>(null),
      view = useRef<EditorView | null>(null),
      latest = useRef(props);
    latest.current = props;
    const dialect = useRef(new Compartment());
    function updateCursor(state: EditorState) {
      const { head } = state.selection.main,
        line = state.doc.lineAt(head);
      if (latest.current.active)
        latest.current.cursor(
          "Ln " + line.number + ", Col " + (1 + head - line.from),
        );
    }
    React.useImperativeHandle(ref, () => ({
      selection() {
        const s = view.current!.state;
        return s.sliceDoc(s.selection.main.from, s.selection.main.to);
      },
      find() {
        openSearchPanel(view.current!);
      },
      focus() {
        view.current?.focus();
      },
    }));
    useLayoutEffect(() => {
      const v = new EditorView({
        parent: host.current!,
        doc: props.initial,
        extensions: [
          EditorView.cspNonce.of(
            document.querySelector<HTMLScriptElement>("script[nonce]")!.nonce!,
          ),
          EditorView.contentAttributes.of({
            "aria-label": "SQL",
            spellcheck: "false",
            autocapitalize: "off",
          }),
          EditorView.theme({}, { dark: true }),
          EditorState.tabSize.of(2),
          dialect.current.of([]),
          lineNumbers(),
          highlightActiveLine(),
          highlightActiveLineGutter(),
          highlightSpecialChars(),
          syntaxHighlighting(colors),
          history(),
          indentOnInput(),
          bracketMatching(),
          highlightSelectionMatches(),
          closeBrackets(),
          autocompletion({ icons: true }),
          keymap.of([
            {
              key: "Mod-Enter",
              run: () => {
                latest.current.run();
                return true;
              },
            },
            ...completionKeymap,
            ...closeBracketsKeymap,
            ...searchKeymap,
            ...historyKeymap,
            ...defaultKeymap,
            indentWithTab,
          ]),
          EditorView.updateListener.of((u) => {
            if (u.docChanged) latest.current.change(u.state.doc.toString());
            if (u.docChanged || u.selectionSet) updateCursor(u.state);
          }),
        ],
      });
      view.current = v;
      return () => v.destroy();
    }, []);
    useEffect(() => {
      view.current!.dispatch({
        effects: dialect.current.reconfigure(
          language(props.tables, props.table, props.fields),
        ),
      });
    }, [props.tables, props.table, props.fields]);
    useEffect(() => {
      if (props.active) {
        view.current!.requestMeasure();
        updateCursor(view.current!.state);
      }
    }, [props.active]);
    return <div ref={host} hidden={!props.active} className="code-host" />;
  },
);

export function download(data: string, filename: string, type: string) {
  const url = URL.createObjectURL(new Blob([data], { type }));
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
