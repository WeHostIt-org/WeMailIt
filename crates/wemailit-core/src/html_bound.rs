//! A bounded run of the HTML tree builder, before `ammonia` runs it for real.
//!
//! The tree builder can create far more elements than the input has tags: an
//! end tag that closes a formatting element implicitly (`</p>` closing `<b>`)
//! leaves it on the list of active formatting elements, and every later start
//! tag or text recreates every such element ("reconstruct the active
//! formatting elements"), so `<p><b title=1></p><p><b title=2></p>…` creates
//! a number of elements quadratic in its length. Counting tags with the
//! tokenizer cannot see that, and foreign content (`<svg><style>…`) makes the
//! tokenizer's view of the text differ from the tree builder's.
//!
//! So the input is parsed by the same parser `ammonia` uses
//! ([`html5ever::parse_fragment`] in a `div` context with the default
//! options, which is how `ammonia::Builder::clean` parses; the default has
//! scripting on, so `noscript` is raw text in both), into a sink that
//! keeps no document: integer handles, parent and sibling links, and depths.
//! It counts every node created and the depth of every node attached, and
//! stops at a node count, a depth, a work count, a step count (below), a
//! parse error count or a deadline. The parser is
//! fed in small chunks; once a bound is passed, the sink stops recording and
//! the next chunk is not fed, so the work after the bound is at most one
//! chunk's worth (each token costs at most the open elements and active
//! formatting elements, which are themselves bounded by the nodes created).
//!
//! Since `ammonia` runs the same parser on the same input, it creates exactly
//! the nodes counted here; input that passed cannot make it build more.
//!
//! Elements are charged for their attributes too: the tree builder copies an
//! element's whole attribute list every time it recreates it (reconstruction,
//! the adoption agency algorithm), so `<p><b a1 … a1000>x` followed by `<p>x`
//! repeated keeps a thousand attributes per four bytes of input in `ammonia`'s
//! document. Every element created (and every `add_attrs_if_missing`) is
//! charged its attribute count and the bytes of their names and values, against
//! a total count, a total of bytes and a count per element.
//!
//! The tree builder cannot be stopped inside a chunk, and some of its work
//! makes no sink call (comparing a new formatting element with the earlier
//! ones copies and sorts both attribute lists), so chunks are small
//! ([`CHUNK`]) and the clock is read at every call that changes the tree.
//!
//! # What `ammonia`'s document does that is not O(1)
//!
//! `ammonia` builds an `RcDom` (its `rcdom.rs`): every node keeps its children
//! in a `Vec`, and text nodes are children too. Of the sink calls, these cost
//! more than a constant, and each is charged here, in *steps*, against
//! [`Bounds::max_steps`] (an upper bound on what `RcDom` does):
//!
//! - `append_before_sibling` finds the sibling by walking its parent's
//!   children from the front, then inserts into that `Vec` (moving the ones
//!   after it), for text as well as nodes: the parent's child count plus one.
//!   Foster parenting does this for every token placed in front of a table,
//!   one per line feed or character reference in `<table>`, then `\n` × n.
//! - `remove_from_parent` walks the parent's children and removes from the
//!   `Vec`: the parent's child count.
//! - `reparent_children` walks the children it moves: their count plus one.
//! - `add_attrs_if_missing` walks the element's attributes: their count plus
//!   the new ones.
//! - `append_based_on_parent_node` is one of `append_before_sibling` or
//!   `append`, charged as such.
//!
//! To charge the true child count, this sink keeps the count of every recorded
//! node's children *including text nodes*, which it models exactly as `RcDom`
//! makes them: text appended after a text node, or inserted right after one,
//! joins it; otherwise it is a new text node. Every other call is O(1) in
//! `RcDom` (`append` pushes onto the `Vec`, joining text to a last text child
//! with an amortised push; the tree builder only ever inserts nodes that have
//! no parent, so the removal inside `append` and `append_before_sibling` finds
//! nothing). Text nodes count against the node bound too.
//!
//! `ammonia` then serialises the document with `html5ever`'s serialiser,
//! whose escaping is not linear either: for every `&` or 0xC2 byte in a text
//! node (U+00A0 and the rest of U+0080–U+00BF start with 0xC2) it looks for
//! the next `<` or `>` in all the rest of the node, so 2 MiB of `&` (or of
//! U+00A0) in one text node scans terabytes. The bytes it would scan are
//! charged against [`Bounds::max_escape_scan`], exactly for text (this sink
//! sees every piece of text and which text node it joins, and `ammonia` never
//! joins text nodes afterwards) and as an upper bound for attribute values
//! (where the search is for `"`, `<` or `>`).
//!
//! `RcDom` also keeps every parse error until the document is dropped (one
//! entry, sometimes a formatted string, per error, and some inputs make one
//! per input byte); they are counted here against [`Bounds::max_errors`]. The
//! tokenizer's errors reach the sink through the tree builder too. Counts here
//! are at least `ammonia`'s: feeding in chunks can only split a run of text
//! into more character tokens (the tokenizer's fast path for text stops at a
//! chunk's end), never join two, so the errors and foster-parenting steps that
//! come per token can only be more; the nodes and text nodes are the same.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{local_name, ns, Attribute, ExpandedName, QualName};

/// Bytes fed to the parser between two checks of the bounds.
pub(super) const CHUNK: usize = 128;

/// Calls that only ask (names, identity) between two looks at the clock;
/// every call that changes the tree reads it.
const CLOCK_EVERY: u64 = 256;

/// The bounds of one run.
#[derive(Debug, Clone, Copy)]
pub(super) struct Bounds {
    /// Most nodes (elements, comments, processing instructions, template
    /// contents) the tree builder may create.
    pub max_nodes: usize,
    /// Deepest nesting of a node below the fragment's root.
    pub max_depth: usize,
    /// Most attributes on all elements created together (copies included).
    pub max_attributes: usize,
    /// Most bytes of attribute names and values on all elements created
    /// together (copies included).
    pub max_attribute_bytes: usize,
    /// Most attributes on one element.
    pub max_element_attributes: usize,
    /// Most steps `ammonia`'s document may take over lists of children and
    /// attributes (see the module documentation).
    pub max_steps: usize,
    /// Most parse errors (`ammonia`'s document keeps them all).
    pub max_errors: usize,
    /// Most bytes the serialiser may scan past characters it escapes (see
    /// the module documentation).
    pub max_escape_scan: u64,
    /// When to give up.
    pub deadline: Instant,
}

/// Why a run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// More nodes (or more text nodes) than [`Bounds::max_nodes`].
    Nodes,
    /// Deeper than [`Bounds::max_depth`].
    Depth,
    /// Moving nodes around (the adoption agency algorithm, foster parenting)
    /// took more than a few visits per node.
    Work,
    /// More attributes (or attribute bytes) than the bounds allow, in all or on
    /// one element.
    Attributes,
    /// More steps over lists of children than [`Bounds::max_steps`].
    Steps,
    /// More parse errors than [`Bounds::max_errors`].
    Errors,
    /// More bytes scanned by the serialiser than [`Bounds::max_escape_scan`].
    Escapes,
    /// The deadline passed.
    Deadline,
}

/// What a completed run saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shape {
    /// Nodes the tree builder created.
    pub nodes: usize,
    /// Deepest nesting of any node below the fragment root, at any time.
    pub depth: usize,
    /// Attributes on the elements created (copies included).
    pub attributes: usize,
    /// Bytes of their names and values.
    pub attribute_bytes: usize,
    /// Text nodes `ammonia`'s document would create.
    pub text_nodes: usize,
    /// Steps charged (see the module documentation).
    pub steps: usize,
    /// Parse errors.
    pub errors: usize,
    /// Bytes the serialiser would scan past escaped characters.
    pub escape_scan: u64,
}

/// No node.
const NONE: u32 = u32::MAX;

/// Handles at or above this are "dead": made after a bound was passed, with no
/// record at all.
const DEAD: u32 = 1 << 31;

/// One recorded node.
#[derive(Debug, Clone, Copy)]
struct Node {
    parent: u32,
    first_child: u32,
    last_child: u32,
    prev: u32,
    next: u32,
    /// A template's contents (a separate fragment, counted as one level below
    /// the template).
    contents: u32,
    /// The document is 0, the fragment's `html` root 1, its children 2…
    depth: u32,
    /// Children in `ammonia`'s document: the recorded ones and text nodes.
    children: u32,
    /// Attributes the element has (an upper bound: `add_attrs_if_missing`
    /// adds only the missing ones).
    attributes: u32,
    /// The last child in `ammonia`'s document is a text node.
    last_text: bool,
    /// The sibling right before this node in `ammonia`'s document is a text
    /// node.
    text_before: bool,
    /// For the last text child: its `&` and 0xC2 bytes since its last `<` or
    /// `>` (see [`Counter::scan_text`]).
    last_text_pending: u32,
    /// The same for the text node right before this node.
    text_before_pending: u32,
}

impl Node {
    const fn new() -> Self {
        Self {
            parent: NONE,
            first_child: NONE,
            last_child: NONE,
            prev: NONE,
            next: NONE,
            contents: NONE,
            depth: 0,
            children: 0,
            attributes: 0,
            last_text: false,
            text_before: false,
            last_text_pending: 0,
            text_before_pending: 0,
        }
    }
}

/// A node handle as the tree builder sees it: the id and what it asks about
/// an element (its name and two flags), so nothing about it has to be looked
/// up, also for dead handles.
#[derive(Debug, Clone)]
pub(super) struct Handle {
    id: u32,
    name: QualName,
    /// A `template`: the id of its contents.
    contents: u32,
    integration_point: bool,
}

/// The counting sink.
pub(super) struct Counter {
    bounds: Bounds,
    nodes: RefCell<Vec<Node>>,
    /// Nodes created, also after the bound (dead ones).
    created: Cell<usize>,
    deepest: Cell<usize>,
    /// Subtree nodes revisited to update depths after moves.
    work: Cell<usize>,
    /// Attributes charged (also after the bound).
    attributes: Cell<usize>,
    /// Bytes of attribute names and values charged.
    attribute_bytes: Cell<usize>,
    /// Text nodes `ammonia`'s document would create.
    texts: Cell<usize>,
    /// Steps over lists of children and attributes charged.
    steps: Cell<usize>,
    /// Parse errors reported.
    errors: Cell<usize>,
    /// Bytes the serialiser would scan past characters it escapes.
    escapes: Cell<u64>,
    /// Operations since the clock was last read.
    ticks: Cell<u64>,
    next_dead: Cell<u32>,
    stop: Cell<Option<Stop>>,
}

impl Counter {
    fn new(bounds: Bounds) -> Self {
        Self {
            bounds,
            nodes: RefCell::new(vec![Node::new()]),
            created: Cell::new(0),
            deepest: Cell::new(0),
            work: Cell::new(0),
            attributes: Cell::new(0),
            attribute_bytes: Cell::new(0),
            texts: Cell::new(0),
            steps: Cell::new(0),
            errors: Cell::new(0),
            escapes: Cell::new(0),
            ticks: Cell::new(0),
            next_dead: Cell::new(DEAD),
            stop: Cell::new(None),
        }
    }

    fn halt(&self, why: Stop) {
        if self.stop.get().is_none() {
            self.stop.set(Some(why));
        }
    }

    fn stopped(&self) -> bool {
        self.stop.get().is_some()
    }

    /// Counts `n` questions and reads the clock every [`CLOCK_EVERY`].
    fn tick(&self, n: u64) {
        let t = self.ticks.get().saturating_add(n);
        if t >= CLOCK_EVERY {
            self.clock();
        } else {
            self.ticks.set(t);
        }
    }

    /// Reads the clock.
    fn clock(&self) {
        self.ticks.set(0);
        if !self.stopped() && Instant::now() >= self.bounds.deadline {
            self.halt(Stop::Deadline);
        }
    }

    /// Charges an element for `attrs`.
    fn charge(&self, attrs: &[Attribute]) {
        if attrs.is_empty() {
            return;
        }
        if attrs.len() > self.bounds.max_element_attributes {
            self.halt(Stop::Attributes);
        }
        let bytes = attrs.iter().fold(0usize, |sum, a| {
            sum.saturating_add(a.name.prefix.as_ref().map_or(0, |p| p.len()))
                .saturating_add(a.name.local.len())
                .saturating_add(a.value.len())
        });
        let count = self.attributes.get().saturating_add(attrs.len());
        let bytes = self.attribute_bytes.get().saturating_add(bytes);
        self.attributes.set(count);
        self.attribute_bytes.set(bytes);
        if count > self.bounds.max_attributes || bytes > self.bounds.max_attribute_bytes {
            self.halt(Stop::Attributes);
        }
    }

    /// Charges `n` steps of `ammonia`'s document over a list.
    fn step(&self, n: usize) {
        let steps = self.steps.get().saturating_add(n);
        self.steps.set(steps);
        if steps > self.bounds.max_steps {
            self.halt(Stop::Steps);
        }
    }

    /// The children of recorded node `id` in `ammonia`'s document.
    fn children(&self, id: u32) -> usize {
        usize::try_from(self.nodes.borrow()[id as usize].children).unwrap_or(usize::MAX)
    }

    /// Counts a text node `ammonia`'s document creates.
    fn new_text(&self) {
        let texts = self.texts.get() + 1;
        self.texts.set(texts);
        if texts > self.bounds.max_nodes {
            self.halt(Stop::Nodes);
        }
    }

    /// A new node id, or a dead one once stopped (or out of room).
    fn new_node(&self) -> u32 {
        let created = self.created.get() + 1;
        self.created.set(created);
        if created > self.bounds.max_nodes {
            self.halt(Stop::Nodes);
        }
        self.clock();
        if self.stopped() {
            let id = self.next_dead.get();
            self.next_dead.set(id.saturating_add(1).max(DEAD));
            return id;
        }
        let mut nodes = self.nodes.borrow_mut();
        match u32::try_from(nodes.len()) {
            Ok(id) if id < DEAD => {
                nodes.push(Node::new());
                id
            }
            _ => {
                drop(nodes);
                self.halt(Stop::Nodes);
                DEAD
            }
        }
    }

    /// Whether `id` is recorded (and the sink still records).
    fn live(&self, id: u32) -> bool {
        id < DEAD && !self.stopped()
    }

    fn element(&self, name: QualName, flags: &ElementFlags) -> Handle {
        let id = self.new_node();
        let contents = if flags.template {
            let contents = self.new_node();
            if self.live(id) && self.live(contents) {
                let mut nodes = self.nodes.borrow_mut();
                nodes[contents as usize].parent = id;
                nodes[id as usize].contents = contents;
            }
            contents
        } else {
            NONE
        };
        Handle {
            id,
            name,
            contents,
            integration_point: flags.mathml_annotation_xml_integration_point,
        }
    }

    fn other(&self) -> Handle {
        Handle {
            id: self.new_node(),
            name: QualName::new(None, ns!(), local_name!("")),
            contents: NONE,
            integration_point: false,
        }
    }

    /// Whether `id` is a child of a recorded node (template contents are not
    /// their template's child).
    fn is_child(nodes: &[Node], id: u32) -> bool {
        let parent = nodes[id as usize].parent;
        parent != NONE && nodes[parent as usize].contents != id
    }

    /// Detaches `id` from its parent (template contents stay with their
    /// template), as `ammonia`'s document removes it from its parent's
    /// children: text nodes on either side stay (and stay apart).
    fn detach(nodes: &mut [Node], id: u32) {
        if !Self::is_child(nodes, id) {
            return;
        }
        let node = nodes[id as usize];
        let parent = &mut nodes[node.parent as usize];
        parent.children = parent.children.saturating_sub(1);
        // What follows now follows what came before this node: a text node if
        // there was one right before it, unless a text node already follows
        // (the two stay separate nodes; the one before can no longer grow).
        if node.next == NONE {
            if !parent.last_text {
                parent.last_text = node.text_before;
                parent.last_text_pending = node.text_before_pending;
            }
        } else {
            let next = &mut nodes[node.next as usize];
            if !next.text_before {
                next.text_before = node.text_before;
                next.text_before_pending = node.text_before_pending;
            }
        }
        let n = &mut nodes[id as usize];
        n.text_before = false;
        n.text_before_pending = 0;
        Self::unlink(nodes, id);
    }

    /// Links detached `id` under `parent`, before `before` (or last), as
    /// `ammonia`'s document inserts it into the parent's children.
    fn insert(nodes: &mut [Node], parent: u32, id: u32, before: u32) {
        let (text_before, pending) = if before == NONE {
            let p = &mut nodes[parent as usize];
            (
                std::mem::take(&mut p.last_text),
                std::mem::take(&mut p.last_text_pending),
            )
        } else {
            let b = &mut nodes[before as usize];
            (
                std::mem::take(&mut b.text_before),
                std::mem::take(&mut b.text_before_pending),
            )
        };
        let n = &mut nodes[id as usize];
        n.text_before = text_before;
        n.text_before_pending = pending;
        let p = &mut nodes[parent as usize];
        p.children = p.children.saturating_add(1);
        Self::link(nodes, parent, id, before);
    }

    /// Charges the serialiser's scans for `text` added to a text node whose
    /// count of pending escaped characters is `pending`, and returns the new
    /// count. `html5ever`'s serialiser, for every `&` or 0xC2 byte (U+00A0 and
    /// the rest of U+0080–U+00BF) it escapes or writes, looks for the next
    /// `<` or `>` in all the rest of the text node before it looks for the
    /// next such byte, so each one costs the distance to the next `<` or `>`
    /// (or the end): every byte that is not `<` or `>` costs one per pending
    /// such character, and a `<` or `>` settles them.
    fn scan_text(&self, pending: u32, text: &str) -> u32 {
        let mut pending = u64::from(pending);
        let mut cost: u64 = 0;
        for b in text.bytes() {
            match b {
                b'<' | b'>' => pending = 0,
                _ => {
                    cost = cost.saturating_add(pending);
                    if b == b'&' || b == 0xC2 {
                        pending += 1;
                    }
                }
            }
        }
        self.escape(cost);
        u32::try_from(pending).unwrap_or(u32::MAX)
    }

    /// Charges `bytes` scanned by the serialiser.
    fn escape(&self, bytes: u64) {
        let total = self.escapes.get().saturating_add(bytes);
        self.escapes.set(total);
        if total > self.bounds.max_escape_scan {
            self.halt(Stop::Escapes);
        }
    }

    /// Charges the serialiser's scans for attribute values: for each `&` or
    /// 0xC2 byte it looks for the next `"`, `<` or `>` in the rest of the
    /// value. Charged as every such byte times the value's length, three
    /// times over: the attribute filter may rewrite a link up to three times
    /// longer (percent-encoding, which also removes `"`, `<` and `>`).
    fn scan_attributes(&self, attrs: &[Attribute]) {
        for a in attrs {
            let specials = a.value.bytes().filter(|b| *b == b'&' || *b == 0xC2).count();
            if specials > 0 {
                let len = u64::try_from(a.value.len()).unwrap_or(u64::MAX);
                let specials = u64::try_from(specials).unwrap_or(u64::MAX);
                self.escape(specials.saturating_mul(len).saturating_mul(3));
            }
        }
    }

    /// Unlinks `id` from its parent and siblings (the links only).
    fn unlink(nodes: &mut [Node], id: u32) {
        let node = nodes[id as usize];
        if node.prev == NONE {
            nodes[node.parent as usize].first_child = node.next;
        } else {
            nodes[node.prev as usize].next = node.next;
        }
        if node.next == NONE {
            nodes[node.parent as usize].last_child = node.prev;
        } else {
            nodes[node.next as usize].prev = node.prev;
        }
        let n = &mut nodes[id as usize];
        n.parent = NONE;
        n.prev = NONE;
        n.next = NONE;
    }

    /// Links unlinked `id` under `parent`, before `before` (or last) (the
    /// links only).
    fn link(nodes: &mut [Node], parent: u32, id: u32, before: u32) {
        let prev = if before == NONE {
            nodes[parent as usize].last_child
        } else {
            nodes[before as usize].prev
        };
        {
            let n = &mut nodes[id as usize];
            n.parent = parent;
            n.prev = prev;
            n.next = before;
        }
        if prev == NONE {
            nodes[parent as usize].first_child = id;
        } else {
            nodes[prev as usize].next = id;
        }
        if before == NONE {
            nodes[parent as usize].last_child = id;
        } else {
            nodes[before as usize].prev = id;
        }
    }

    /// Sets the depth of `id` (just attached under its parent) and of
    /// everything below it, checking the depth bound.
    fn settle(&self, id: u32) {
        let mut nodes = self.nodes.borrow_mut();
        let parent = nodes[id as usize].parent;
        let depth = nodes[parent as usize].depth + 1;
        let mut stack = vec![(id, depth)];
        let mut visited: u64 = 0;
        while let Some((n, d)) = stack.pop() {
            nodes[n as usize].depth = d;
            // The fragment's root is depth 1: its children are nesting level 1.
            let level = usize::try_from(d.saturating_sub(1)).unwrap_or(usize::MAX);
            if level > self.deepest.get() {
                self.deepest.set(level);
                if level > self.bounds.max_depth {
                    self.halt(Stop::Depth);
                    return;
                }
            }
            visited += 1;
            // A subtree has at most every recorded node; more means a cycle,
            // which a correct tree builder never makes: stop rather than loop.
            if visited > u64::try_from(nodes.len()).unwrap_or(u64::MAX) {
                drop(nodes);
                self.halt(Stop::Work);
                return;
            }
            let node = nodes[n as usize];
            let mut child = node.first_child;
            while child != NONE {
                stack.push((child, d + 1));
                child = nodes[child as usize].next;
            }
            if node.contents != NONE {
                stack.push((node.contents, d + 1));
            }
        }
        drop(nodes);
        // The first visit is the attached node itself; the rest are moves.
        let work = self.work.get() + usize::try_from(visited - 1).unwrap_or(usize::MAX);
        self.work.set(work);
        if work > self.bounds.max_nodes.saturating_mul(8).saturating_add(4096) {
            self.halt(Stop::Work);
        }
        self.tick(visited);
    }

    fn attach(&self, parent: u32, child: u32, before: u32) {
        self.clock();
        if !self.live(parent) || !self.live(child) || parent == child {
            return;
        }
        {
            let mut nodes = self.nodes.borrow_mut();
            Self::detach(&mut nodes, child);
            Self::insert(&mut nodes, parent, child, before);
        }
        self.settle(child);
    }

    /// Text appended as the last child of `parent`.
    fn append_text(&self, parent: u32, text: &str) {
        if !self.live(parent) {
            return;
        }
        let (joins, pending) = {
            let mut nodes = self.nodes.borrow_mut();
            let p = &mut nodes[parent as usize];
            let joins = p.last_text;
            if !joins {
                p.last_text = true;
                p.last_text_pending = 0;
                p.children = p.children.saturating_add(1);
            }
            (joins, p.last_text_pending)
        };
        if !joins {
            self.new_text();
        }
        let pending = self.scan_text(pending, text);
        if self.live(parent) {
            self.nodes.borrow_mut()[parent as usize].last_text_pending = pending;
        }
    }

    /// Text inserted right before `sibling`, a child of `parent`.
    fn insert_text(&self, parent: u32, sibling: u32, text: &str) {
        let (joins, pending) = {
            let mut nodes = self.nodes.borrow_mut();
            let joins = nodes[sibling as usize].text_before;
            if !joins {
                let s = &mut nodes[sibling as usize];
                s.text_before = true;
                s.text_before_pending = 0;
                let p = &mut nodes[parent as usize];
                p.children = p.children.saturating_add(1);
            }
            (joins, nodes[sibling as usize].text_before_pending)
        };
        if !joins {
            self.new_text();
        }
        let pending = self.scan_text(pending, text);
        if self.live(sibling) {
            self.nodes.borrow_mut()[sibling as usize].text_before_pending = pending;
        }
    }
}

impl TreeSink for Counter {
    type Handle = Handle;
    type Output = ();
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) {}

    /// `ammonia`'s document keeps every one: counted.
    fn parse_error(&self, _msg: std::borrow::Cow<'static, str>) {
        let errors = self.errors.get() + 1;
        self.errors.set(errors);
        if errors > self.bounds.max_errors {
            self.halt(Stop::Errors);
        }
    }

    fn get_document(&self) -> Handle {
        Handle {
            id: 0,
            name: QualName::new(None, ns!(), local_name!("")),
            contents: NONE,
            integration_point: false,
        }
    }

    fn elem_name<'a>(&'a self, target: &'a Handle) -> ExpandedName<'a> {
        self.tick(1);
        target.name.expanded()
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        self.charge(&attrs);
        self.scan_attributes(&attrs);
        let handle = self.element(name, &flags);
        if self.live(handle.id) {
            self.nodes.borrow_mut()[handle.id as usize].attributes =
                u32::try_from(attrs.len()).unwrap_or(u32::MAX);
        }
        handle
    }

    fn create_comment(&self, _text: StrTendril) -> Handle {
        self.other()
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Handle {
        self.other()
    }

    /// O(1) in `ammonia`'s document (a push; text joins a last text child).
    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.clock();
        match child {
            NodeOrText::AppendNode(child) => self.attach(parent.id, child.id, NONE),
            NodeOrText::AppendText(text) => self.append_text(parent.id, &text),
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        prev_element: &Handle,
        child: NodeOrText<Handle>,
    ) {
        self.clock();
        let has_parent =
            self.live(element.id) && self.nodes.borrow()[element.id as usize].parent != NONE;
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &Handle) -> Handle {
        Handle {
            id: target.contents,
            name: QualName::new(None, ns!(), local_name!("")),
            contents: NONE,
            integration_point: false,
        }
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.tick(1);
        x.id == y.id
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    /// `ammonia`'s document walks the parent's children to find `sibling`,
    /// then inserts into them (text too, unless it joins a text node right
    /// before `sibling`): charged the parent's child count plus one.
    fn append_before_sibling(&self, sibling: &Handle, new_node: NodeOrText<Handle>) {
        self.clock();
        if !self.live(sibling.id) {
            return;
        }
        let parent = self.nodes.borrow()[sibling.id as usize].parent;
        if parent == NONE || !Self::is_child(&self.nodes.borrow(), sibling.id) {
            return;
        }
        self.step(self.children(parent).saturating_add(1));
        match new_node {
            NodeOrText::AppendNode(node) => {
                if sibling.id != node.id {
                    self.attach(parent, node.id, sibling.id);
                }
            }
            NodeOrText::AppendText(text) => {
                if !self.stopped() {
                    self.insert_text(parent, sibling.id, &text);
                }
            }
        }
    }

    /// `<html>` or `<body>` again: `ammonia`'s document collects the names it
    /// has and adds the attributes it does not have yet. Charged in full, and
    /// the walk over the names as steps.
    fn add_attrs_if_missing(&self, target: &Handle, attrs: Vec<Attribute>) {
        self.clock();
        self.charge(&attrs);
        if self.live(target.id) {
            let added = u32::try_from(attrs.len()).unwrap_or(u32::MAX);
            let had = {
                let mut nodes = self.nodes.borrow_mut();
                let node = &mut nodes[target.id as usize];
                let had = node.attributes;
                node.attributes = had.saturating_add(added);
                had
            };
            self.step(usize::try_from(had.saturating_add(added)).unwrap_or(usize::MAX));
        }
    }

    /// `ammonia`'s document walks the parent's children to find `target` and
    /// removes it from them: charged the parent's child count.
    fn remove_from_parent(&self, target: &Handle) {
        self.clock();
        if !self.live(target.id) || !Self::is_child(&self.nodes.borrow(), target.id) {
            return;
        }
        let parent = self.nodes.borrow()[target.id as usize].parent;
        self.step(self.children(parent));
        if self.live(target.id) {
            Self::detach(&mut self.nodes.borrow_mut(), target.id);
        }
    }

    /// `ammonia`'s document moves all of `node`'s children (text nodes
    /// included, without joining any) to the end of `new_parent`'s: charged
    /// their count plus one.
    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        self.clock();
        if !self.live(node.id) || !self.live(new_parent.id) || node.id == new_parent.id {
            return;
        }
        self.step(self.children(node.id).saturating_add(1));
        if self.stopped() {
            return;
        }
        // The counts and text flags move as `ammonia` moves the `Vec`.
        let first = {
            let mut nodes = self.nodes.borrow_mut();
            let from = nodes[node.id as usize];
            if from.children == 0 {
                return;
            }
            let to = nodes[new_parent.id as usize];
            if from.first_child != NONE && !nodes[from.first_child as usize].text_before {
                // The first child is this node, which now follows the new
                // parent's last child.
                let first = &mut nodes[from.first_child as usize];
                first.text_before = to.last_text;
                first.text_before_pending = to.last_text_pending;
            }
            let to = &mut nodes[new_parent.id as usize];
            to.children = to.children.saturating_add(from.children);
            to.last_text = from.last_text;
            to.last_text_pending = from.last_text_pending;
            let from = &mut nodes[node.id as usize];
            from.children = 0;
            from.last_text = false;
            from.last_text_pending = 0;
            from.first_child
        };
        let mut child = first;
        while child != NONE && !self.stopped() {
            let next = self.nodes.borrow()[child as usize].next;
            {
                let mut nodes = self.nodes.borrow_mut();
                Self::unlink(&mut nodes, child);
                Self::link(&mut nodes, new_parent.id, child, NONE);
            }
            self.settle(child);
            child = next;
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Handle) -> bool {
        handle.integration_point
    }
}

/// Runs the tree builder over `html` as `ammonia` does, within `bounds`.
pub(super) fn run(html: &str, bounds: Bounds) -> Result<Shape, Stop> {
    run_with(html, bounds, |_, result| result)
}

/// [`run`], and the nodes the sink recorded (the document included) and
/// created (dead ones included) by the time it stopped.
#[cfg(test)]
pub(super) fn run_measured(html: &str, bounds: Bounds) -> (Result<Shape, Stop>, usize, usize) {
    run_with(html, bounds, |sink, result| {
        (result, sink.nodes.borrow().len(), sink.created.get())
    })
}

/// [`run`], and the child count of every recorded node (by handle: the
/// document is 0, then in the order the tree builder created them, a
/// template's contents right after the template).
#[cfg(test)]
pub(super) fn run_children(html: &str, bounds: Bounds) -> (Result<Shape, Stop>, Vec<u32>) {
    run_with(html, bounds, |sink, result| {
        (
            result,
            sink.nodes.borrow().iter().map(|n| n.children).collect(),
        )
    })
}

fn run_with<R>(
    html: &str,
    bounds: Bounds,
    done: impl FnOnce(&Counter, Result<Shape, Stop>) -> R,
) -> R {
    let mut parser = html5ever::parse_fragment(
        Counter::new(bounds),
        html5ever::ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("div")),
        vec![],
        false,
    );
    let mut rest = html;
    while !rest.is_empty() {
        let mut end = rest.len().min(CHUNK);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (chunk, tail) = rest.split_at(end);
        rest = tail;
        parser.process(StrTendril::from(chunk));
        let sink = &parser.tokenizer.sink.sink;
        if !sink.stopped() && Instant::now() >= sink.bounds.deadline {
            sink.halt(Stop::Deadline);
        }
        if let Some(why) = sink.stop.get() {
            return done(sink, Err(why));
        }
    }
    // The end of input can still close and create elements.
    parser.tokenizer.end();
    let sink = &parser.tokenizer.sink.sink;
    let result = match sink.stop.get() {
        Some(why) => Err(why),
        None => Ok(Shape {
            nodes: sink.created.get(),
            depth: sink.deepest.get(),
            attributes: sink.attributes.get(),
            attribute_bytes: sink.attribute_bytes.get(),
            text_nodes: sink.texts.get(),
            steps: sink.steps.get(),
            errors: sink.errors.get(),
            escape_scan: sink.escapes.get(),
        }),
    };
    done(sink, result)
}
