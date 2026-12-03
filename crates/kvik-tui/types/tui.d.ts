// The declaration of the public module `kvik:tui`.

/**
 * The terminal interface: `run` starts it, and the types and the stateless helpers serve its views. An import of this
 * module starts nothing, so code that does not run the interface can use the helpers. Each registration has an owner,
 * a name of letters, digits, and `-`, `_`, `.`: the `Tui` of `run` has the owner `app`, and a host that hosts several
 * parts gives each part a `Tui` of its own owner. A bare name gets the prefix `<owner>:`. Coordinates are local cells from 0. Text offsets are UTF-16 units, as in JavaScript
 * strings. An `add*` or `set*` method that registers something returns a remover, `() => void`. A second call of a
 * remover does nothing. `wrapRoot`, `overlay`, and `dialog` return a `Mount`: its `close` removes the view.
 * `setDocument`, `setText`, and `setItems` change the content of a widget, so they return nothing.
 */
declare module "kvik:tui" {
  /** A size in cells. */
  export interface Size {
    readonly width: number;
    readonly height: number;
  }

  /** A cell: its column and its row, both from 0. */
  export interface Point {
    readonly column: number;
    readonly row: number;
  }

  /** A rectangle of cells: its top left cell, and its size. */
  export interface Rect extends Point, Size {}

  /** A steady block, underline, or bar. No shape keeps the shape of the terminal settings. */
  export type CursorShape = "block" | "underline" | "bar";

  /** The cursor of a view: its cell, local to the view, and its shape. */
  export interface Cursor extends Point {
    readonly shape?: CursorShape | undefined;
  }

  /** The axis of a stack. `row` places the children from left to right, and `column` from top to bottom. */
  export type Direction = "row" | "column";

  /** The modifiers of a key or a mouse event. A terminal reports only shift, alt, and ctrl with a mouse event. */
  export interface Modifiers {
    readonly shift: boolean;
    readonly alt: boolean;
    readonly ctrl: boolean;
    readonly super: boolean;
    readonly hyper: boolean;
    readonly meta: boolean;
  }

  type FunctionNumber =
    | 1
    | 2
    | 3
    | 4
    | 5
    | 6
    | 7
    | 8
    | 9
    | 10
    | 11
    | 12
    | 13
    | 14
    | 15
    | 16
    | 17
    | 18
    | 19
    | 20
    | 21
    | 22
    | 23
    | 24
    | 25
    | 26
    | 27
    | 28
    | 29
    | 30
    | 31
    | 32
    | 33
    | 34
    | 35;

  /** `character` for a key of one character, else the name of the key. A function key past 35 is `unknown`. */
  export type KeyCode =
    | "character"
    | "enter"
    | "tab"
    | "backspace"
    | "esc"
    | "insert"
    | "delete"
    | "left"
    | "right"
    | "up"
    | "down"
    | "pageup"
    | "pagedown"
    | "home"
    | "end"
    | "menu"
    | `f${FunctionNumber}`
    | "unknown";

  /** A key press from the terminal. `strokeOf` gives its stroke, as a key spec names it. */
  export interface KeyEvent {
    readonly type: "key";
    readonly code: KeyCode;
    /** The character of a `character` key, else "". */
    readonly character: string;
    /** The key with shift on the current layout, from a kitty terminal, else "". */
    readonly shifted: string;
    /** The key at the same place on a US layout, from a kitty terminal, else "". `strokeOf` does not read it. */
    readonly baseLayout: string;
    /** The text that the key types, else "". */
    readonly text: string;
    readonly modifiers: Modifiers;
  }

  /** The button of a mouse event: a button, `none` for a motion, a direction of the wheel, or `button<n>`. */
  export type MouseButton =
    | "left"
    | "middle"
    | "right"
    | "none"
    | "wheelup"
    | "wheeldown"
    | "wheelleft"
    | "wheelright"
    | `button${number}`;

  /**
   * A mouse event, local to the view. A captured drag can leave the rect of the view, so its coordinates can be
   * negative or past the size.
   */
  export interface MouseEvent extends Point {
    readonly type: "mouse";
    readonly button: MouseButton;
    /**
     * `cancel` ends a capture without a release, as when a modal opens during a drag. `motion` has the button `none` and
     * causes no frame by itself. A handler that changes the look asks for a frame, as `setDecorations` does.
     */
    readonly action: "press" | "release" | "motion" | "drag" | "cancel";
    readonly modifiers: Modifiers;
  }

  /** A paste of text into the terminal. */
  export interface PasteEvent {
    readonly type: "paste";
    readonly text: string;
  }

  /** The input that `addInputHandler` sees. A mouse event there is in the cells of the screen. */
  export type InputEvent = KeyEvent | MouseEvent | PasteEvent;

  /** The names of the base palette. Each one has a color for a dark and a light background. */
  export type PaletteColor =
    | "fg"
    | "bg"
    | "surfaceFg"
    | "strongFg"
    | "accent"
    | "accentMuted"
    | "surface"
    | "warn"
    | "danger"
    | "pendingBg"
    | "errorBg"
    | "diffAddBg"
    | "diffDelBg";

  /** A color: a palette index from 0 to 255, `#` and six hex digits, `reset`, or a name of the base palette. */
  export type Color = number | `#${string}` | "reset" | PaletteColor;

  /** A style: the colors and the attributes of a cell. `inherits` names a style group whose fields fill the missing ones. */
  export interface Style {
    readonly fg?: Color | undefined;
    readonly bg?: Color | undefined;
    /** The color of the underline. It does not turn the underline on. */
    readonly underlineColor?: Color | undefined;
    readonly bold?: boolean | undefined;
    readonly dim?: boolean | undefined;
    readonly italic?: boolean | undefined;
    readonly reverse?: boolean | undefined;
    readonly underline?: boolean | undefined;
    readonly inherits?: string | undefined;
  }

  /** A change of a style group: a field changes, `null` deletes it, and a missing field stays. */
  export type StylePatch = { readonly [K in keyof Style]?: Style[K] | null };

  /** What a theme gives for one background. Each part is optional, and what it leaves out keeps its look. */
  export interface ThemeLook {
    /**
     * The colors of the palette. A group takes the color that it names, also a group that the theme does not name.
     * A cell without a color takes `fg`, and a cell without a background takes `bg`. A `bg` also fills the cells that
     * no view draws.
     */
    readonly palette?: { readonly [K in PaletteColor]?: number | `#${string}` | "reset" } | undefined;
    /** The colors for a terminal without 24-bit color. A color that this leaves out comes from `palette`. */
    readonly palette256?: { readonly [K in PaletteColor]?: number | "reset" } | undefined;
    /** The changes of style groups. They win per field over each `styles.add`, and `null` deletes a field. */
    readonly groups?: Readonly<Record<string, StylePatch>> | undefined;
  }

  /**
   * A theme. With one look it gives that look for both backgrounds. What it leaves out comes from the theme that it
   * inherits, then from each `styles.add`, then from the theme `default`.
   */
  export interface Theme {
    /** The name of a theme below this one. This theme wins per field and per color. */
    readonly inherits?: string | undefined;
    readonly dark?: ThemeLook | undefined;
    readonly light?: ThemeLook | undefined;
  }

  /** A command: a key binding names it, and `commands.list` gives it to a list of commands, such as the slash list. */
  export interface Command {
    /**
     * The name: letters, digits, and `:`, `-`, `_`, `.`. A bare name gets the prefix `<owner>:` of the owner, so
     * `open` of the owner `notes` is `notes:open`. A qualified name must start with the prefix of the owner. A name
     * that exists already makes `commands.add` throw a `TypeError`.
     */
    readonly name: string;
    /** One line for a list of commands, beside the name. */
    readonly description?: string | undefined;
    /**
     * The word that a user types in a chat, such as `model` for `/model`. Without it, the command has no slash form, and
     * it runs by a key or by `commands.run`. The word has no space. The first command with a word keeps it. A later one
     * shows its full name.
     */
    readonly slash?: string | undefined;
    /**
     * More words that run the command, such as `clear` for `/new`. The list of slash commands shows them as
     * `/new (clear)`. Only a command with `slash` uses aliases. A slash word wins over an alias, and an earlier alias
     * wins over a later one.
     */
    readonly aliases?: readonly string[] | undefined;
    /**
     * A hint for the text after the slash word, such as `<mode>`. With it, `/word some text` in a chat runs the command
     * with `"some text"` as `args`. Without it, that draft stays a message.
     */
    readonly argumentHint?: string | undefined;
    /**
     * Run the command. Give `false` when it did nothing: a key binding then passes the key on, and a slash draft stays
     * in the editor. A promise counts as a run. The keymap does not wait for it, so the keys go on during the run.
     */
    readonly run: (args: unknown) => false | void | Promise<void>;
    /** False when the command cannot run now. A disabled command passes its key on. */
    readonly enabled?: (() => boolean) | undefined;
  }

  /** A command as `commands.list` gives it. */
  export interface CommandItem {
    readonly name: string;
    readonly description?: string | undefined;
    /** The word that this command answers to. A later command with a taken word has its full name here. */
    readonly slash?: string | undefined;
    /** The aliases that this command answers to, without the words that a slash word or an earlier alias won. */
    readonly aliases?: readonly string[] | undefined;
    readonly argumentHint?: string | undefined;
    readonly enabled: boolean;
  }

  /** An item of the status bar: plain data that a view of a bar draws. */
  export interface StatusEntry {
    readonly text: string;
    readonly side: "left" | "right";
    /** A lower order comes first on its side. */
    readonly order: number;
    /** A bar that has no room drops the item of the lowest priority first. The default is 0. */
    readonly priority?: number | undefined;
    readonly style?: CanvasStyle | undefined;
  }

  /** An item of the status bar with its id, `<owner>:<id>`. */
  export interface StatusItem extends StatusEntry {
    readonly id: string;
    readonly priority: number;
  }

  /** The level of a notice. */
  export type NoticeLevel = "debug" | "info" | "warn" | "error";

  /**
   * A notice of the host or of an owner. A notice with the same fields as the last one raises `count`. The host can add
   * its own fields: it declares them in an augmentation of this interface.
   */
  export interface Notice {
    readonly level: NoticeLevel;
    /** The owner, `console`, `core`, or a source of the host. */
    readonly source: string;
    readonly text: string;
    readonly count: number;
  }

  /** A style group name, a style, or a list of style group names and styles. A later item wins per field. */
  export type CanvasStyle = string | Style | readonly (string | Style)[];

  /**
   * What a view draws on.
   * Use it only during the draw call that gets it.
   * A draw outside its rect is cut off.
   */
  export interface Canvas extends Size {
    /** Write `text` on one row and return the column after it. */
    readonly text: (column: number, row: number, text: string, style?: CanvasStyle) => number;
    readonly fill: (column: number, row: number, width: number, height: number, style?: CanvasStyle) => void;
    /**
     * Draw `image` in `width` × `height` cells from (`column`, `row`), cut to the canvas. The terminal fits the image in
     * the cells and keeps its aspect, so `tui.imageRows` gives the `height` for a `width`. kitty and Ghostty show the
     * image itself; another terminal with 24-bit color shows half-blocks of two pixels for each cell. Without 24-bit
     * color, for a closed image, and for a live image before its first frame, it draws nothing.
     */
    readonly drawImage: (
      image: ImageBitmap | LiveImage,
      column: number,
      row: number,
      width: number,
      height: number,
    ) => void;
    /** A canvas for a part of this one, cut to this one. */
    readonly region: (column: number, row: number, width: number, height: number) => Canvas;
  }

  /** An image that is decoded once, as the `ImageBitmap` of the web. The terminal keeps it until `close`. */
  export interface ImageBitmap {
    /** The width in pixels, or 0 after `close`. */
    readonly width: number;
    /** The height in pixels, or 0 after `close`. */
    readonly height: number;
    /** Free the image, also in the terminal. A second call does nothing. */
    readonly close: () => void;
  }

  /**
   * An image whose frames its owner replaces, for a live pane such as a simulator. It keeps one image in the terminal,
   * so each frame only uploads again. With kitty images, a draw scales a frame to the pixels of its cells. A frame fits
   * the cells of the draw before its `update`, so after the pane grows the frame looks soft until the next `update`.
   */
  export interface LiveImage {
    /** The width in pixels of the frame that shows, or 0 before the first frame and after `close`. */
    readonly width: number;
    /** The height in pixels of the frame that shows, or 0 before the first frame and after `close`. */
    readonly height: number;
    /**
     * Decode the image `bytes` (PNG, JPEG, GIF, or WebP) at once as the next frame. The frame before stays on the
     * screen until a draw shows the new one. The promise resolves when a draw showed the frame, or when a newer update
     * replaced it before that, so a loop that waits for it sends no frame faster than the screen shows them. A hidden
     * image draws no frame, so the loop waits too. When `tui.images` is false, it resolves at once. The promise
     * rejects when the bytes are no image. After `close` it does nothing.
     */
    readonly update: (bytes: Uint8Array) => Promise<void>;
    /** Free the image, also in the terminal. The waiting updates resolve. A second call does nothing. */
    readonly close: () => void;
  }

  /** A child of a view and its rect, local to the view. */
  export interface Placement {
    readonly view: View;
    readonly rect: Rect;
  }

  /** Anything that draws. An object (`satisfies View`) or a class. */
  export interface View {
    /** The children and their rects. The core draws each child after its parent, and it routes the input of each child. */
    readonly layout?: ((size: Size) => readonly Placement[]) | undefined;
    /** Draw the view. `focused` is true when the view or a child has the focus. */
    readonly draw: (canvas: Canvas, focused: boolean) => void;
    /**
     * Fill the rect of the view before its draw. This style is the base of each style of the view and its children,
     * and a later style wins per field.
     */
    readonly style?: CanvasStyle | undefined;
    /** True when a click or `tui.focus` can give the view the focus. The main view can take it without this. */
    readonly focusable?: boolean | undefined;
    /**
     * False when a press gives the focus to the nearest parent that takes it. `tui.focus` still works. The main view
     * takes a press anyway.
     */
    readonly focusOnPress?: boolean | undefined;
    readonly onFocusChange?: ((focused: boolean) => void) | undefined;
    /** The context atoms of the keymap while the view is on the focus path. */
    readonly contexts?: readonly string[] | undefined;
    /** True when the view takes the key. */
    readonly onKey?: ((event: KeyEvent) => boolean) | undefined;
    readonly onMouse?: ((event: MouseEvent) => boolean) | undefined;
    readonly onPaste?: ((event: PasteEvent) => boolean) | undefined;
    /** The cursor of the focused view, or `undefined` for none. */
    readonly cursor?: (() => Cursor | undefined) | undefined;
    /** The view inside this one that takes the first focus of this view. A later focus returns to the last one. */
    readonly initialFocus?: View | undefined;
    /**
     * What a reload keeps of the main view: the factory of `tui.setMain` gets it back as `saved`. The core calls it only
     * on the main view.
     */
    readonly snapshot?: (() => JsonValue) | undefined;
  }

  /** A selection from `anchor`, where it started, to `head`, where the caret is. */
  export interface Selection<P> {
    readonly anchor: P;
    readonly head: P;
  }

  /** How a text widget looks: the cursor shape when it has the focus, and a prompt before its text. */
  export interface TextAppearance {
    readonly cursorShape?: CursorShape | undefined;
    readonly prompt?: string | undefined;
    readonly promptStyle?: string | Style | undefined;
  }

  /** A style over a range of a text widget. `wholeRows` styles each row of the range from edge to edge. */
  export interface Decoration<P> {
    readonly range: Selection<P>;
    readonly style: string | Style;
    readonly wholeRows?: boolean | undefined;
  }

  /**
   * The part of one owner in a text widget: key contexts, an appearance, decorations, and handlers. Each `set` method
   * replaces only this part, and its remover brings back the value before it, unless a later call replaced it. A later
   * extension wins per appearance field and per decoration style field. `close()` and the abort of the signal of
   * `extend` remove the whole part. After that, each call does nothing.
   */
  export interface TextExtension<P, E> {
    /** Add context atoms of the keymap while the widget is on the focus path. */
    setContexts: (atoms: readonly string[]) => () => void;
    /** Set how the widget looks while it has this extension. */
    setAppearance: (appearance: TextAppearance) => () => void;
    /** Set the styles over ranges of the widget. */
    setDecorations: (decorations: readonly Decoration<P>[]) => () => void;
    /**
     * Take a key of the focused widget: `true` stops it. A `beforeKeymap` handler runs before the keymap. A key that it
     * takes ends a pending key sequence. A `beforeDefault` handler (the default) runs after the keymap and before the
     * editing of the widget. The newest handler of a phase runs first.
     */
    addKeyHandler: (handler: (event: KeyEvent) => boolean, phase?: "beforeDefault" | "beforeKeymap") => () => void;
    /** Take a mouse event before the widget: `true` stops it. A handler can return `false` to only watch. */
    addMouseHandler: (handler: (event: MouseEvent) => boolean) => () => void;
    addPasteHandler: (handler: (event: PasteEvent) => boolean) => () => void;
    addChangeListener: (listener: (event: E) => void) => () => void;
    /** Remove the whole part of the owner. A second call does nothing. */
    close: () => void;
  }

  /** A range of UTF-16 offsets. `to` is not in the range. */
  export interface OffsetRange {
    readonly from: number;
    readonly to: number;
  }

  /** The unit of a column: graphemes, or terminal cells. */
  export type ColumnUnit = "grapheme" | "cell";

  /** The side of a boundary that a position takes: the end of what comes before it, or the start of what follows. */
  export type Bias = "before" | "after";

  /**
   * Rows of a text widget and the map between a position and a point. A column counts cells unless `unit` says
   * graphemes. A column in a grapheme or a label snaps to its start (`before`) or its end (`after`).
   */
  export interface TextCoordinates<P> {
    readonly count: number;
    /** The text of `row`, or "" for a row that does not exist. */
    text: (row: number) => string;
    /** The position at `point`: `bias` defaults to `before`. A column past the row gives the end of the row. */
    at: (point: Point, unit?: ColumnUnit, bias?: Bias) => P | undefined;
    /** The point of `position`: `bias` defaults to `after`, so a position at a soft break goes on the next row. */
    point: (position: P, unit?: ColumnUnit, bias?: Bias) => Point | undefined;
  }

  /** A view of text that each owner can extend: an editor or a text view. Points are cells local to the widget. */
  export interface TextWidget<P, E> extends View {
    readonly role: string;
    /** The display rows: soft wraps make rows, and a label shows in place of its source. */
    readonly rows: TextCoordinates<P>;
    /** The rows that the widget shows. */
    readonly visibleRows: OffsetRange;
    /** A new part of the owner of `signal`. */
    extend: (signal: AbortSignal) => TextExtension<P, E>;
    /**
     * The position at a cell of the widget. A column past a row gives the row end. A row outside the text gives
     * `undefined`.
     */
    hitTest: (point: Point) => P | undefined;
    /** The cell of `position` in the widget, or `undefined` when it does not show. */
    screenAt: (position: P) => Point | undefined;
    /** Scroll the least to show `position`. `false` when it cannot show. */
    ensureVisible: (position: P) => boolean;
  }

  /**
   * The image of an image span: a JSON value that the host gives, such as a reference to its stored bytes. The host
   * declares its fields in an augmentation of this interface. The editor keeps a frozen copy.
   */
  export interface EditorMedia {}

  /** A range of an editor that shows a label and edits as one unit: a long paste, or an image (one U+FFFC). */
  export type EditorSpan = OffsetRange &
    (
      | { readonly kind: "paste"; readonly label: string }
      | { readonly kind: "image"; readonly label: string; readonly media: Readonly<EditorMedia> }
    );

  /** The draft of an editor: its text, its selection, and its spans. */
  export interface EditorState {
    readonly text: string;
    readonly selection: Selection<number>;
    readonly spans: readonly EditorSpan[];
  }

  /** One effective edit: `from` and `to` in the text before it, the inserted text, and its spans from 0. */
  export interface TextEdit extends OffsetRange {
    readonly text: string;
    readonly spans: readonly EditorSpan[];
  }

  /**
   * A change of an editor. `reset` puts a new draft, `restore` puts a saved state back, and `selection` moves only the
   * selection. `changes` holds the edits of an `edit`.
   */
  export interface EditorChange {
    readonly kind: "edit" | "reset" | "restore" | "selection";
    readonly before: EditorState;
    readonly after: EditorState;
    readonly changes: readonly TextEdit[];
  }

  export interface EditorOptions {
    /** The default role is `field`. The role is a context atom of the keymap while the editor has the focus. */
    readonly role?: "composer" | "field" | undefined;
    /** The group of related widgets, such as a composer and its transcript. The default is a new group. */
    readonly group?: object | undefined;
    /** The default is true. A one-line editor writes each line end as a space. */
    readonly multiline?: boolean | undefined;
    /** Show one `•` for each grapheme and each span, as for a password. The state keeps the text. */
    readonly mask?: boolean | undefined;
    /** The first draft of the editor. The default is an empty draft. */
    readonly state?: EditorState | undefined;
    /** The text that an empty editor shows. */
    readonly placeholder?: string | undefined;
    /** The look of the editor, such as its prompt. A `TextExtension` can change it later. */
    readonly appearance?: TextAppearance | undefined;
    /** Get the state at Enter. The editor keeps the draft, so the owner resets it when it wants an empty editor. */
    readonly onSubmit?: ((state: EditorState) => void) | undefined;
  }

  /**
   * An editor of text with spans. Offsets are UTF-16 units. An edit keeps whole graphemes and whole spans. The editor
   * types text and handles backspace, delete, the arrows, home, and end. Shift with a move extends the selection.
   * Enter calls the `onSubmit` option when it exists. In a multiline editor, shift+enter, alt+enter, and ctrl+j add a
   * line end.
   */
  export class TextEditor implements TextWidget<number, EditorChange> {
    constructor(options?: EditorOptions);
    readonly kind: "editor";
    readonly role: string;
    readonly focusable: true;
    /** The default is true. False gives a press to the parent, as for a field that its owner drives. */
    focusOnPress: boolean;
    readonly state: EditorState;
    /** The logical lines, split at the line ends. */
    readonly lines: TextCoordinates<number>;
    readonly rows: TextCoordinates<number>;
    readonly visibleRows: OffsetRange;
    readonly contexts: readonly string[];
    /** The selection head. A set collapses the selection. */
    caret: number;
    selection: Selection<number>;
    /**
     * Replace `from` to `to` with `text`. A range grows to whole graphemes and spans, and an insertion goes to the
     * nearest boundary (a tie goes after). The caret goes to the next whole boundary after `text`. Span offsets start
     * at 0 in `text`.
     */
    replace(from: number, to: number, text: string, spans?: readonly EditorSpan[]): void;
    /** Put a new draft. */
    reset(state: EditorState): void;
    /** Put a saved state back, as an undo does. */
    restore(state: EditorState): void;
    /** The count of rows of the text at `width` cells, with the prompt. A width of 0 gives 0. */
    heightFor(width: number): number;
    /** Give the state to the `onSubmit` option. Without the option, do nothing. */
    submit(): void;
    extend(signal: AbortSignal): TextExtension<number, EditorChange>;
    hitTest(point: Point): number | undefined;
    screenAt(position: number): Point | undefined;
    ensureVisible(position: number): boolean;
    layout(size: Size): readonly Placement[];
    draw(canvas: Canvas, focused: boolean): void;
    cursor(): Cursor | undefined;
    onKey(event: KeyEvent): boolean;
    onMouse(event: MouseEvent): boolean;
    onPaste(event: PasteEvent): boolean;
  }

  /** A place in a text document: an offset in the text of one section of one item. */
  export interface TextPosition {
    readonly item: string;
    readonly section: string;
    readonly offset: number;
  }

  /** A range of a text widget, from `from` to `to`. `to` is not in the range. */
  export interface TextRange {
    readonly from: TextPosition;
    readonly to: TextPosition;
  }

  /**
   * A part of an item, such as a reply, a tool title, or a tool output. `render` gives its rows at a width, and the
   * offsets of their sources index `text`. Without `render`, the text wraps plainly. A render with no rows hides it.
   * A render can run again for one width, and its rows must stay the same.
   */
  export interface TextSection {
    readonly id: string;
    /** A `label` is a title line, such as the header of a tool. */
    readonly kind: "text" | "label";
    readonly text: string;
    readonly render?: ((width: number) => readonly TextRow[]) | undefined;
  }

  /** One entry of a document, such as a message. Its section ids are unique in the item. */
  export interface TextItem {
    readonly id: string;
    readonly sections: readonly TextSection[];
  }

  /** The content of a text view. Its item ids are unique, and a changed item is a new object. */
  export interface TextDocument {
    readonly id: string;
    readonly items: readonly TextItem[];
  }

  /** A change of a text view. `revision` grows by one with each change. */
  export interface TextViewChange {
    readonly kind: "document" | "layout" | "scroll" | "selection";
    readonly revision: number;
  }

  /** The scroll of a list of items, such as a `ScrollList` or the list of a `TextView`. */
  export interface ScrollControl {
    readonly state: ScrollState;
    readonly scrollBy: (rows: number) => void;
    readonly scrollTo: (row: number) => void;
    /** Go to the bottom and follow the tail. */
    readonly followTail: () => void;
    /** Put row `row` of the item `id` at the top, as far as the rows below allow. `false` without that row. */
    readonly scrollToItem: (id: string, row?: number) => boolean;
    /** Scroll the least to show row `row` of the item `id`. `false` when it cannot show. */
    readonly ensureVisible: (id: string, row?: number) => boolean;
    /** Give each later state to `listener`, until the remover runs. */
    readonly addChangeListener: (listener: (state: ScrollState) => void) => () => void;
  }

  export interface TextViewOptions {
    /** The items to show. `setDocument` replaces them later. */
    readonly document: TextDocument;
    /** The default role is `text`. */
    readonly role?: "transcript" | "text" | undefined;
    /** The group of related widgets, such as a composer and its transcript. The default is a new group. */
    readonly group?: object | undefined;
    /** The cursor shape of the caret. A text view draws no prompt. */
    readonly appearance?: TextAppearance | undefined;
    /** Act on a click without a drag, and on `activate()`. `link` is the target of the segment at the position. */
    readonly onActivate?: ((position: TextPosition, link: string | undefined) => void) | undefined;
    /** Stay at the bottom while items grow. The default is false. */
    readonly followTail?: boolean | undefined;
    /** Load older items when the view shows the top, as `ScrollListOptions.onTopReached` does. */
    readonly onTopReached?: (() => void | Promise<void>) | undefined;
  }

  /**
   * A read-only view of a document of items and sections, on a scroll list. A position stays on its section when other
   * items change. A drag selects, and the release copies the selection. The view has no default keys.
   */
  export class TextView implements TextWidget<TextPosition, TextViewChange> {
    constructor(options: TextViewOptions);
    readonly kind: "textView";
    readonly role: string;
    readonly focusable: true;
    /** The default is false: a press goes on to the parent, so a click or a selection keeps the focus. */
    focusOnPress: boolean;
    readonly document: TextDocument;
    readonly revision: number;
    readonly scroll: ScrollControl;
    readonly rows: TextCoordinates<TextPosition>;
    readonly visibleRows: OffsetRange;
    readonly contexts: readonly string[];
    caret: TextPosition | undefined;
    selection: Selection<TextPosition> | undefined;
    /** Replace the document. With the same document id, a caret or selection end stays while its position is valid. */
    setDocument(document: TextDocument): void;
    /** Negative when `first` comes before `second` in the document, 0 when they are equal, else positive. */
    compare(first: TextPosition, second: TextPosition): number;
    /** The text of `range`: its display copy (the default), or the source text of its sections. */
    text(range: TextRange, format?: "display" | "source"): string;
    /** Call the `onActivate` option with `position` and the link of its segment. Return `false` without the option. */
    activate(position: TextPosition): boolean;
    extend(signal: AbortSignal): TextExtension<TextPosition, TextViewChange>;
    hitTest(point: Point): TextPosition | undefined;
    screenAt(position: TextPosition): Point | undefined;
    ensureVisible(position: TextPosition): boolean;
    layout(size: Size): readonly Placement[];
    draw(canvas: Canvas, focused: boolean): void;
    cursor(): Cursor | undefined;
    onKey(event: KeyEvent): boolean;
    onMouse(event: MouseEvent): boolean;
    onPaste(event: PasteEvent): boolean;
  }

  /** A placed text widget. `signal` aborts when the widget leaves the tree. */
  export interface PlacedWidget {
    readonly widget: TextEditor | TextView;
    readonly group: object;
    readonly signal: AbortSignal;
  }

  /** The placed text widgets of all owners. */
  export interface WidgetRegistry {
    readonly list: () => readonly PlacedWidget[];
    /** Give `attach` the current mounts, then each new mount. Run a cleanup when its mount leaves or the watch ends. */
    readonly addWatcher: (attach: (mount: PlacedWidget) => (() => void) | undefined) => () => void;
  }

  /**
   * The source of a segment. A `text` mapping has one source unit for each shown unit, so an offset in the segment
   * maps to `from` plus that offset. A `replacement` stands for its whole source range, such as a list mark for "- ".
   */
  export interface SourceMapping extends OffsetRange {
    readonly kind: "text" | "replacement";
  }

  /** A styled piece of a row. A segment with `copy: false`, such as alignment padding, stays out of a copy. */
  export interface Segment {
    readonly text: string;
    readonly style?: CanvasStyle | undefined;
    /** The source of the segment. A layout segment, such as the indent of a wrapped list item, has none. */
    readonly source?: SourceMapping | undefined;
    /** The target of the link that the segment belongs to. */
    readonly link?: string | undefined;
    readonly copy?: boolean | undefined;
  }

  /** The row `index` of `image`, which takes `width` × `height` cells from the column `column` of its first row. */
  export interface ImageRow {
    readonly image: ImageBitmap;
    readonly column: number;
    readonly index: number;
    readonly width: number;
    readonly height: number;
  }

  /** One row of rendered text. */
  export interface TextRow {
    readonly segments: readonly Segment[];
    /** The text after this row in a copy: "\n" after a line, " " after a wrap at a space, "" in a split word. */
    readonly join: string;
    /** The part of an image that the row shows after its segments. A copy and a search see no text in it. */
    readonly image?: ImageRow | undefined;
  }

  /** The kind and the source range of one Markdown block. A code block has its fence language, or "". */
  export type MarkdownBlock = OffsetRange &
    (
      | { readonly kind: "code"; readonly language: string }
      | { readonly kind: "heading" | "paragraph" | "quote" | "rule" | "list" | "table" }
    );

  /**
   * A Markdown text as styled rows. A text that grows through `setText` or `append` parses again only its last two
   * blocks. Calls share the cached rows of a text that changes, so do not change them. A text that stays keeps only its
   * source, and each read parses it. The style groups are `markdown.*`, and `styles.add` changes their look. Each source
   * offset indexes `source()`.
   */
  export class Markdown {
    constructor(text?: string);
    /** The source with each "\r\n" and "\r" as "\n". */
    source(): string;
    /** Replace the source. `false` when it is the same. */
    setText(text: string): boolean;
    /** Add `fragment` at the end. A "\r\n" split between two fragments is one line break. */
    append(fragment: string): void;
    /** The blocks in source order. */
    blocks(): readonly MarkdownBlock[];
    /** The rows at `width`, with an empty row between two blocks. */
    rows(width: number): readonly TextRow[];
  }

  /** The place of a scroll list: `top` is the first shown display row. `total` counts the rows of all items. */
  export interface ScrollState {
    readonly top: number;
    readonly height: number;
    readonly total: number;
    /** The view stays at the bottom while items grow. */
    readonly following: boolean;
    /** An item below the view changed while the list did not follow the tail. */
    readonly changedBelow: boolean;
    /**
     * The item at the top and its row there. A change keeps that item at the top. When the item goes, its nearest
     * neighbor takes its place. Without rows, it is `undefined`.
     */
    readonly anchor: { readonly id: string; readonly row: number } | undefined;
  }

  export interface ScrollListOptions<T extends object> {
    /** The first items. `setItems` replaces them later. */
    readonly items?: readonly T[] | undefined;
    /** An id that stays the same for one item across updates. Two items cannot share one id. */
    readonly id: (item: T) => string;
    /**
     * Give the rows of `item` at `width` cells. The list keeps the height of each item and the rows of recent items, so
     * it can call this again for the same item and width. The rows must stay the same.
     */
    readonly render: (item: T, width: number) => readonly TextRow[];
    /** Stay at the bottom while items grow. The default is false. */
    readonly followTail?: boolean | undefined;
    /**
     * Load older items when the view shows the top. The list calls it once for each visit of the top or update of the
     * items there, and not again while a call runs. Return a promise to hold the next call until the load ends.
     */
    readonly onTopReached?: (() => void | Promise<void>) | undefined;
  }

  /**
   * Items as rows that scroll by display rows. The list paints only the shown rows. The top item and its row stay
   * across a prepend, an update, and a resize. The wheel scrolls; the owner binds the keys.
   */
  export class ScrollList<T extends object> implements View, ScrollControl {
    constructor(options: ScrollListOptions<T>);
    readonly items: readonly T[];
    readonly state: ScrollState;
    /**
     * Replace the items. An item object that stays keeps its height at one width, so give a new object for a changed
     * item.
     */
    setItems(items: readonly T[]): void;
    scrollBy(rows: number): void;
    scrollTo(row: number): void;
    followTail(): void;
    scrollToItem(id: string, row?: number): boolean;
    ensureVisible(id: string, row?: number): boolean;
    /**
     * The item at absolute display row `row`, counted from the start of the list.
     * The result has the item-local row index and its text.
     * Return `undefined` when `row` is not a display row.
     */
    rowAt(row: number): { readonly item: T; readonly row: number; readonly text: TextRow } | undefined;
    /**
     * The first absolute display row and the rows of the item `id`.
     * Return `undefined` when the id is absent.
     */
    rowsOf(id: string): { readonly start: number; readonly rows: readonly TextRow[] } | undefined;
    addChangeListener(listener: (state: ScrollState) => void): () => void;
    layout(size: Size): readonly Placement[];
    draw(canvas: Canvas, focused: boolean): void;
    onMouse(event: MouseEvent): boolean;
  }

  /** A fuzzy match: a higher score is a better match, and `ranges` mark the matched letters of the text. */
  export interface FuzzyMatch {
    readonly score: number;
    readonly ranges: readonly OffsetRange[];
  }

  /**
   * The fuzzy match of `query` in `text`, or `undefined` when the letters of `query` do not appear in order. The match
   * ignores case. Consecutive letters and the starts of words score higher. Each range covers whole graphemes. The
   * score values can change between versions; only their order counts.
   */
  export function fuzzyMatch(query: string, text: string): FuzzyMatch | undefined;

  /** A ranked item, with the ranges of its label to mark. */
  export interface PickerMatch<T> {
    readonly item: T;
    readonly ranges?: readonly OffsetRange[] | undefined;
  }

  export interface PickerOptions<T> {
    /** The items to choose from. `setItems` replaces them later. */
    readonly items: readonly T[];
    /** An id that stays the same for one item. New items keep the selection on it; a new query selects the first result. */
    readonly id: (item: T) => string;
    /** The text of an item. The default rank matches the query against it. */
    readonly label: (item: T) => string;
    /** The picker shows this dim text after the label. The default rank does not match it. It can run again for one item. */
    readonly detail?: ((item: T) => string) | undefined;
    /**
     * The shown items for a query, in their final order. The picker does not sort them again. The default matches
     * each label with `fuzzyMatch`: the best score first, ties in input order, and all items for an empty query.
     */
    readonly rank?: ((query: string, items: readonly T[]) => readonly PickerMatch<T>[]) | undefined;
    /**
     * The rows of a match. The default shows the label with its ranges marked, then the detail. It marks a selected
     * row. It can run again for one match, width, and selection, and the rows must stay the same.
     */
    readonly render?: ((match: PickerMatch<T>, width: number, selected: boolean) => readonly TextRow[]) | undefined;
    /** Enter chooses the selected item. A left press on a result selects it and chooses it. */
    readonly onChoose: (item: T) => void;
    /** Esc cancels. The owner closes the picker. */
    readonly onCancel: () => void;
    /** Called after each change of the selection, also the first one. A query without a result gives `undefined`. */
    readonly onSelectionChange?: ((item: T | undefined) => void) | undefined;
  }

  /**
   * A search field over a list of ranked items. Up and Down move the selection and stop at the ends. Enter chooses,
   * and Esc cancels. The picker opens no overlay of its own.
   */
  export class Picker<T> implements View {
    constructor(options: PickerOptions<T>);
    readonly input: TextEditor;
    /** The item that is selected now, or `undefined` for a query without a result. */
    readonly selectedItem: T | undefined;
    /** The picker takes the focus and gives it to its search field. */
    readonly focusable: boolean;
    readonly initialFocus: View;
    query: string;
    setItems(items: readonly T[]): void;
    move(rows: number): void;
    /** `false` without a selected item. */
    choose(): boolean;
    cancel(): void;
    layout(size: Size): readonly Placement[];
    draw(canvas: Canvas, focused: boolean): void;
    onKey(event: KeyEvent): boolean;
    onMouse(event: MouseEvent): boolean;
  }

  /** A change of `tui.focusedView`. */
  export interface FocusChange {
    /** The deepest view on the focus path before the change. */
    readonly previousView: View | undefined;
    /** The deepest view on the focus path after the change. */
    readonly focusedView: View | undefined;
  }

  /** An image of the clipboard as PNG. */
  export interface ClipboardImage {
    readonly bytes: Uint8Array;
    readonly mimeType: "image/png";
  }

  /** A mounted view. `close()` runs once by any path, and `signal` aborts at the close. */
  export interface Mount {
    readonly close: () => void;
    readonly signal: AbortSignal;
  }

  /** Make the view of a new mount. A throw closes the mount and gives one fault. */
  export type ViewFactory = (mount: Mount) => View;

  /** Make a root view around `inner`, the root below it. A throw closes the mount and gives one fault. */
  export type RootFactory = (mount: Mount, inner: View) => View;

  /**
   * Make the main view. `saved` is the value of `View.snapshot` of the main view before a reload, when this owner made
   * that view, else `null`. A throw closes the mount, gives one fault, and leaves the main view empty.
   */
  export type MainFactory = (mount: Mount, saved: JsonValue) => View;

  /** A key of a dialog, with its label in the footer. Two keys in a row with one label share one entry. */
  export interface DialogKey {
    /** One stroke, as `parseKeys` reads it, such as `enter` or `u`. A spec of more strokes throws. */
    readonly key: string;
    /** The text after the key in the footer, such as `apply`. */
    readonly label: string;
    /** Whether the key works now. A key that does not work stays out of the footer. The default is `() => true`. */
    readonly when?: (() => boolean) | undefined;
    /** The action of the key. */
    readonly run: () => void;
  }

  /**
   * A dialog: a modal overlay with an optional head row, a body, and a footer of the keys that work now. A keymap
   * binding of a key wins over a dialog key. Then the body gets each key, and the dialog gets what the body leaves. Up,
   * down, page up, and page down move `scroll`, when the option is set. An Esc that the body leaves closes the dialog;
   * a picker body takes Esc and closes it in its `onCancel`. A dialog key on `esc` replaces that close.
   */
  export interface DialogOptions {
    /** The text of the head row, or a function that gives it at each draw. Without it, the dialog has no head row. */
    readonly title?: string | (() => string) | undefined;
    /** The view between the head row and the footer. It gets the first focus when it can take it. */
    readonly body: View;
    /** The scroll of the body, such as `textView.scroll` or a `ScrollList`. Without it, the dialog does not scroll. */
    readonly scroll?: ScrollControl | undefined;
    /** The keys of the dialog, in footer order. */
    readonly keys?: readonly DialogKey[] | undefined;
    /** The height of the dialog at the bottom of the screen. The default is 13. */
    readonly rows?: number | undefined;
    /** The dialog closes when this signal aborts, for example at the close of its view. */
    readonly signal?: AbortSignal | undefined;
  }

  /**
   * What `tui.select` shows: a picker in a dialog. Equal items are one choice. For more control, use `Picker` and
   * `tui.dialog`.
   */
  export interface SelectOptions<T>
    extends Pick<PickerOptions<T>, "items" | "label" | "detail" | "rank" | "render">,
      Pick<DialogOptions, "title" | "signal"> {}

  /** What `tui.prompt` shows: a text field in a dialog. */
  export interface PromptOptions extends Pick<DialogOptions, "title" | "signal"> {
    /** The dim text of an empty field. */
    readonly placeholder?: string | undefined;
    /** The first text of the field. The default is empty. */
    readonly text?: string | undefined;
    /** Show each character as a mask, for a secret. */
    readonly mask?: boolean | undefined;
    /**
     * Check or use the text at Enter. A throw or a rejection keeps the dialog open and shows its message below the field.
     * The dialog waits for a promise and takes no second Enter until then.
     */
    readonly onSubmit?: ((text: string) => void | Promise<void>) | undefined;
  }

  /** What `tui.confirm` shows: a question in a dialog. Enter confirms, and Esc does not. */
  export interface ConfirmOptions extends Pick<DialogOptions, "title"> {
    /** The question. A long text wraps and scrolls. */
    readonly text: string;
    /** The label of Enter in the footer. The default is `yes`. */
    readonly confirmLabel?: string | undefined;
    /** The label of Esc in the footer. The default is `no`. */
    readonly cancelLabel?: string | undefined;
    /** The dialog closes when this signal aborts, and the answer is `false`. */
    readonly signal?: AbortSignal | undefined;
  }

  /** How an overlay shows. */
  export interface OverlayOptions {
    /** Default true: a modal takes the focus and all input below it. A float takes only what it handles. */
    readonly modal?: boolean | undefined;
    /** The rect of the overlay. Default: the full screen. */
    readonly place?: ((size: Size) => Rect) | undefined;
  }

  /** The size of a child of `stack`: cells, a share of the rest, or cells from the size of the stack. */
  export type StackSize = number | "fill" | ((size: Size) => number);

  /** One child of `stack`. */
  export interface StackChild {
    /** The view of the child. */
    readonly view: View;
    /** The size of the child along the axis of the stack. */
    readonly size: StackSize;
  }

  export type JsonValue =
    | null
    | boolean
    | number
    | string
    | readonly JsonValue[]
    | { readonly [key: string]: JsonValue };

  /** The surface of one owner. Each registration and mount belongs to the owner, and the stop of the owner removes it. */
  export interface Tui {
    /** The size of the terminal now, in cells. */
    readonly size: Size;
    /** The background of the terminal now. A change draws a new frame. */
    readonly background: "dark" | "light";
    /** Whether the terminal shows 24-bit colors. Else a color maps to the 256 colors of the terminal. */
    readonly truecolor: boolean;
    /**
     * Make the main view with `create`: the view below each root of `wrapRoot` and each overlay. It covers the screen,
     * takes the focus, and takes a press without `focusable`. The last call wins, and the remover brings back the
     * factory before it. A change shows a new main view at once, and the old one closes. Without a factory, and after
     * the close of its mount, the main view is empty.
     *
     * ```ts
     * tui.setMain((mount, saved) => notes(mount, typeof saved === "string" ? saved : ""));
     * ```
     */
    readonly setMain: (create: MainFactory) => () => void;
    /** The deepest view on the focus path. */
    readonly focusedView: View | undefined;
    /**
     * Give the focus to `view`, when the view is placed and can take the focus. `false` otherwise. A view of the root
     * keeps the focus beneath a modal until the modal closes.
     */
    readonly focus: (view: View) => boolean;
    /** Give each later change of `focusedView` to `listener`. */
    readonly addFocusListener: (listener: (change: FocusChange) => void) => () => void;
    /**
     * Call `callback` once after `delay` milliseconds, and draw a frame after it. The remover cancels the call, and the
     * stop of the owner cancels it too. A frame test moves this time with `advance`.
     */
    readonly addTimer: (delay: number, callback: () => void) => () => void;
    /** The time in milliseconds on the clock of `addTimer`. The difference of two times is a duration. `advance` moves it. */
    readonly now: () => number;
    /**
     * Add a root view around the current root. A later call wraps this root. The close removes only this root. A root that does not place `inner` covers the screen.
     *
     * ```ts
     * tui.wrapRoot((mount, inner) => stack("row", [{ view: inner, size: "fill" }, { view: sidebar, size: 42 }]));
     * ```
     */
    readonly wrapRoot: (create: RootFactory) => Mount;
    /**
     * Show the view that `create` makes over the main view and the roots. A modal overlay (the default) takes the focus
     * and all input until `close`. With `modal: false`, the overlay is a float that takes only the input that it handles.
     */
    readonly overlay: (create: ViewFactory, options?: OverlayOptions) => Mount;
    /** Open a dialog. Gives its mount; `close` closes the dialog. */
    readonly dialog: (options: DialogOptions) => Mount;
    /**
     * Show the text of `title` as the window title of the terminal. The core reads it at each frame, so after a change
     * of its state, call `requestFrame`. The last call wins, and the remover brings back the title before it. Without a
     * title, and after the quit, the terminal shows the title of the shell. The terminal drops control characters.
     *
     * ```ts
     * tui.setTitle(() => `notes · ${fileName}`);
     * ```
     */
    readonly setTitle: (title: () => string) => () => void;
    /**
     * Give each key, mouse, and paste event to `handler` before the focused widget, the keymap, and the views see it,
     * also under a modal. A `true` answer takes the event, and nothing else gets it. The newest handler sees an event
     * first.
     *
     * ```ts
     * tui.addInputHandler((event) => {
     *   lastInput = tui.now();
     *   return false;
     * });
     * ```
     */
    readonly addInputHandler: (handler: (event: InputEvent) => boolean) => () => void;
    /**
     * Add a guard of each quit: `guard` gets the function that lets the quit go on, and it can call that function later
     * or never. Each guard in add order gets a call after the guard before it lets the quit go on, so one owner cannot
     * drop the guard of another. The host writes the `text` of each call, when there is one, after it restores the
     * terminal. A kill of the process does not ask.
     */
    readonly addQuitGuard: (guard: (quit: (text?: string) => void) => void) => () => void;
    /**
     * Let the user choose one of `items` in a dialog. Gives the item, or `undefined` for Esc, an abort of `signal`, and
     * a stop of the owner during the wait. A call after the stop throws, as each call of a stopped owner does.
     */
    readonly select: <T>(options: SelectOptions<T>) => Promise<T | undefined>;
    /**
     * Ask the user for a line of text in a dialog. Gives the text that Enter accepts, or `undefined` for Esc, an abort of
     * `signal`, and a stop of the owner during the wait.
     */
    readonly prompt: (options: PromptOptions) => Promise<string | undefined>;
    /** Ask the user a question in a dialog. Gives `true` for Enter, and `false` for Esc, an abort, and a stop. */
    readonly confirm: (options: ConfirmOptions) => Promise<boolean>;
    readonly commands: {
      /**
       * Add `command`. The name follows the rule of `Command.name`, and a name that exists throws a `TypeError`. The
       * remover removes only this command.
       */
      readonly add: (command: Command) => () => void;
      /**
       * Run a command. A bare name gets the prefix of this owner, and a qualified name runs a command of any owner,
       * such as `core:quit`. `false` when the command is missing or disabled, or when its run gives `false`,
       * else `true`.
       */
      readonly run: (name: string, args?: unknown) => boolean;
      /** Each command in the order of its add, with its state now. */
      readonly list: () => readonly CommandItem[];
    };
    readonly keys: {
      /**
       * Bind the key spec `spec`, as `parseKeys` reads it, to the command `command`. `options.in` is the context atom
       * of the keymap that the binding needs, and the default is `root`. A bare `command` gets the prefix `<owner>:`
       * of this owner, and a qualified one names a command of any owner, also one that comes later. A binding of a
       * missing or disabled command passes the key on. When a binding of one key is deeper than a sequence that starts
       * with that key, the binding runs first, and the sequence waits only when its command gives `false`.
       */
      readonly add: (spec: string, command: string, options?: { readonly in?: string | undefined }) => () => void;
      /** The keys of the pending sequence, such as `ctrl+k`, or "". */
      readonly pending: () => string;
      /** The key specs bound to `command`, each one once, the newest first. */
      readonly list: (command: string) => readonly string[];
    };
    readonly styles: {
      /** Change style groups, and return the remover of the change. A later call wins per field. */
      readonly add: (groups: Readonly<Record<string, StylePatch>>) => () => void;
      /**
       * Add a theme, and return its remover. It applies nothing until it is active. The newest of a name wins. The name
       * `default` is reserved for the look of the host.
       */
      readonly addTheme: (name: string, theme: Theme) => () => void;
      /** The names of the themes, `default` first. */
      readonly themes: () => readonly string[];
      /** The name of the active theme. A change draws a new frame. */
      readonly theme: string;
      /**
       * Make `name` the active theme, also before that theme comes. The last call wins, and the remover brings back the
       * theme before it. The stop of the owner removes its calls.
       */
      readonly setTheme: (name: string) => () => void;
    };
    /**
     * The notice history of the terminal interface: the last 100 notices with their repeat counts, also the notices from
     * before the start of the owner.
     */
    readonly notices: {
      /** The kept notices, the oldest first. */
      readonly list: () => readonly Notice[];
      /** Call `listener` with each later notice of the history. */
      readonly addListener: (listener: (notice: Notice) => void) => () => void;
    };
    /**
     * The items of the status bar. A bare id gets the prefix of the owner. When the owner stops, the core deletes its
     * items. The core sets `core:keys` while a key sequence waits for its next stroke.
     */
    readonly status: {
      /**
       * Set the item `id`. A bare id gets the prefix `<owner>:` of this owner, and a qualified id must start with it.
       * The same id replaces the item. The returned function deletes the item while this entry is
       * the newest one of `id`.
       */
      readonly set: (id: string, entry: StatusEntry) => () => void;
      /** Each item of each owner, in no set order: a bar orders them. */
      readonly list: () => readonly StatusItem[];
      /** Call `listener` after each later change of the items. A throw of `listener` goes to the call that changed them. */
      readonly addChangeListener: (listener: () => void) => () => void;
    };
    /** The text widgets that are placed now, with a watch for each new one: the way to extend the widget of another owner. */
    readonly widgets: WidgetRegistry;
    /** Ask for a frame in `delay` milliseconds. Many asks give one frame. Ask after a state change outside the input. */
    readonly requestFrame: (delay?: number) => void;
    /**
     * An image of the `bytes` (PNG, JPEG, GIF, or WebP) for `Canvas.drawImage`, as `createImageBitmap` of the web. Its
     * size comes from the header at once; its first draw decodes it, and a later frame shows it. The promise rejects
     * when the bytes are no image.
     */
    readonly createImageBitmap: (bytes: Uint8Array) => Promise<ImageBitmap>;
    /** True when `Canvas.drawImage` draws: with kitty images, or with half-blocks in a terminal with 24-bit color. */
    readonly images: boolean;
    /** An empty live image. It draws nothing until its first frame. */
    readonly createLiveImage: () => LiveImage;
    /** The rows that `image` takes at `width` cells with its aspect. A closed or empty image takes 0 rows. */
    readonly imageRows: (image: ImageBitmap | LiveImage, width: number) => number;
    readonly clipboard: {
      /** Send `text` to the clipboard of the terminal. */
      readonly writeText: (text: string) => void;
      /**
       * The image of the system clipboard as PNG, or `undefined` when it contains no image, as for text only. It reads a
       * PNG image, and on macOS also a TIFF image. It needs a display. On Linux, a display that does not answer also
       * gives `undefined`. The promise rejects when the read fails.
       */
      readonly readImage: () => Promise<ClipboardImage | undefined>;
    };
  }

  /** A color of a frame cell: a palette index from 0 to 255, or `#` and six lower-case hex digits. */
  export type ScreenColor = number | `#${string}`;

  /** The style of a frame cell: each color that is not the default, and each attribute that is on. */
  export interface CellStyle {
    readonly fg?: ScreenColor;
    readonly bg?: ScreenColor;
    readonly underlineColor?: ScreenColor;
    readonly bold?: true;
    readonly dim?: true;
    readonly italic?: true;
    readonly reverse?: true;
    readonly underline?: true;
  }

  export interface ScreenCell {
    readonly text: string;
    /** The cells of the grapheme. 0 is the second cell of a wide grapheme, with no text. */
    readonly width: 0 | 1 | 2;
    readonly style: CellStyle;
  }

  /** One drawn frame of a test screen: the rows of cells, and the cursor in screen cells. */
  export interface Frame extends Size {
    readonly cells: readonly (readonly ScreenCell[])[];
    readonly cursor: Cursor | undefined;
    /** The window title that the frame gave the terminal, or `undefined` for the title of the shell. */
    readonly title: string | undefined;
  }

  /**
   * Start the terminal interface of the program on the display of the host, and give its `Tui`, whose owner is `app`.
   * The keys `ctrl+c ctrl+c` quit and `ctrl+z` suspends. A second call in a runtime throws, and so does a call in a
   * runtime without a display.
   *
   * ```ts
   * const tui = run();
   * tui.setMain(() => ({ draw: (canvas) => canvas.text(0, 0, "Hello") }));
   * ```
   */
  export function run(): Tui;

  /** A layout of children in a row or a column. Sized children take their cells in order; `fill` shares the rest. */
  export function stack(direction: Direction, children: readonly StackChild[]): View;

  /** The cells of `text`. */
  export function measure(text: string): number;
  /** The milliseconds between two frames of `spinner`. */
  export const SPINNER_INTERVAL: number;
  /**
   * The frame of a spinner `elapsed` milliseconds after its start. Draw again each `SPINNER_INTERVAL` to animate it:
   * `tui.addTimer(SPINNER_INTERVAL, tick)` in `tick`, and `spinner(tui.now() - start)` in `draw`.
   */
  export function spinner(elapsed: number): string;
  /**
   * The UTF-16 offset, the UTF-16 length, and the cells of each grapheme of `text`, three numbers each: grapheme `n` is
   * at `3 * n`. The packed form keeps a long text fast; an object for each grapheme costs about 15 times more.
   */
  export function graphemes(text: string): Int32Array;
  /** The UTF-16 length of the longest grapheme prefix of `text` that fits in `cells`. */
  export function fit(text: string, cells: number): number;
  /** `text` in at most `width` cells. A cut text ends with `…`, inside `width`. A `width` of 0 or less gives `""`. */
  export function truncate(text: string, width: number): string;
  /** One row of `wrap`: the UTF-16 range of the row in the text, and `soft` when a wrap ends it, not a line end. */
  export interface WrappedRow {
    readonly start: number;
    readonly end: number;
    readonly soft: boolean;
  }

  /**
   * The rows of `text` at `width` cells. A line end ends a row. A soft break comes after the last space when the text
   * from that space fits, else before the grapheme that does not fit. A tab counts as a space. With `head`, only the
   * first `head` rows stay.
   */
  export function wrap(text: string, width: number, head?: number): WrappedRow[];
  /**
   * The strokes of the key spec `spec`, in the form that `strokeOf` gives. White space separates the strokes. A stroke
   * is `ctrl+alt+super+shift+key`: a named key in lower case (`enter`, `esc`, `space`, `pagedown`, `f5`), or one
   * character. A character keeps its case, and shift without ctrl, alt, or super folds into it: `shift+g` is `G`. A
   * shifted symbol is its own character: write `!`, not `shift+1`. With ctrl, alt, or super, the character is lower
   * case and shift drops: `ctrl+shift+a` is `ctrl+a`. A spec that names no key throws a `TypeError`.
   */
  export function parseKeys(spec: string): readonly string[];
  /** The stroke of `event`, as `parseKeys` writes it, or "" for a key that no spec names, such as one with hyper. */
  export function strokeOf(event: KeyEvent): string;
}
