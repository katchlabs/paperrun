# Word template rules

## Text and data

Use ordinary Word paragraphs and table cells. Text fields, conditionals and loops also work in supported header, footer, footnote and endnote parts. Keep tags together when authoring. The compiler can coalesce tags split across ordinary runs, such as a name edited in the middle of a Word sentence.

| Purpose | Example | Input |
| --- | --- | --- |
| Scalar | `{{deal.name}}` | Nonempty string or JSON number |
| Conditional branch | `{% if investor.entity %}` | JSON boolean |
| Alternate branch | `{% elif investor.trust %}` | JSON boolean |
| Default | `{% else %}` | No value |
| Close branch | `{% endif %}` | No value |
| Iterate | `{% for item in exhibits %}` | Array of objects |
| Read current row | `{{item.title}}` | Property on the current object |
| Finish iteration | `{% endfor %}` | No value |

Provide nested objects for dotted paths. Use names beginning with a letter or underscore, followed by letters, digits or underscores. Keep loop aliases distinct. A required value in an active branch must exist. False and zero are valid. A missing list is an error. An empty list removes the repeated content.

Prepare the exact display strings in the calling application. This dialect does not evaluate arbitrary code, perform money arithmetic, follow URLs to fetch data, or offer unescaped XML insertion. Literal `{{` and `{%` are reserved in supplied values. Floating Word text boxes accept single-line scalar substitutions outside loops.

## Repeat a table row

Put each of the following in a separate row of the same table. The first and last rows contain only a control in one cell. Leave their other cells empty.

| Reference | Description |
| --- | --- |
| `{% for item in exhibits %}` | |
| `{{item.ref}}` | `{{item.title}}` |
| `{% endfor %}` | |

Enable Word's repeating header property on the real heading row. Check cases with zero, one and many records. An individual row taller than a page needs a continuation design.

## Reserve signing areas

Use a separate paragraph on plain white paper for each directive. Tables are useful for side-by-side roles. Place the directives in the main body, outside loops and floating text boxes.

```text
{% signature investor width=195 height=40 %}
{% date investor %}
{% name manager %}
{% initials manager %}
```

Dimensions use PDF points (72 per inch). Width can be 35–480 points and height 15–100 points. Keep the space inside the printable area. Give each party a stable role such as `investor` or `manager`. A role identifies a place in the template. It never authorizes a person.

The editable result reserves space with transparent inline pictures. The layout pass locates them. The API and CLI also inspect the relevant PDF pages for ink in the target interiors. A missing, conflicting, overlapping or obstructed region must be investigated. Do not reuse a previous render's positions after pagination changes.

## Visual placement

The playground starts with an untagged DOCX. Bracketed text and underscore lines are suggestions. Pick the occurrences you want to replace. For keyboard placement, focus a field and press Enter. Tab through the available blanks and press Enter again to place it. Escape cancels the selection. An inline drop inserts a tag at a word boundary. An open-space drop creates a positioned text box tied to a paragraph. A signing field takes a whole blank line. Select a placement and click **Remove field**, or use Undo. **Edit JSON** provides the field values. **Download → Word template** saves the reusable file.

The visual editor targets ordinary body text and simple cells. A diagnostic layout copy uses color to associate glyphs with source paragraphs and only returns matched text. Complex controls, unusual glyphs, links, drawings, multi-page paragraphs and certain imported objects can have no selectable range. Use Word to author complex structures. Opening a pre-tagged document switches to data and preview mode.

## Review before use

Check at least two different sets of data. Verify the longest names, every conditional branch, headers, footers and page boundaries. Confirm the correct role above every signing area. Review warning messages and inspect the final PDF. Test again when fonts, renderer dependencies or the document change.
