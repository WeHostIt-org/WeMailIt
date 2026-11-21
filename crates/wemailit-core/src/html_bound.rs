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
//! options, which is how `ammonia::Builder::clean` parses), into a sink that
//! keeps no document: integer handles, parent and sibling links, and depths.
//! It counts every node created and the depth of every node attached, and
//! stops at a node count, a depth, a work count or a deadline. The parser is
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
    /// When to give up.
    pub deadline: Instant,
}

/// Why a run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// More nodes than [`Bounds::max_nodes`].
    Nodes,
    /// Deeper than [`Bounds::max_depth`].
    Depth,
    /// Moving nodes around (the adoption agency algorithm, foster parenting)
    /// took more than a few visits per node.
    Work,
    /// More attributes (or attribute bytes) than the bounds allow, in all or on
    /// one element.
    Attributes,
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

    /// Detaches `id` from its parent (template contents stay with their
    /// template).
    fn detach(nodes: &mut [Node], id: u32) {
        let node = nodes[id as usize];
        if node.parent == NONE || nodes[node.parent as usize].contents == id {
            return;
        }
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

    /// Links detached `id` under `parent`, before `before` (or last).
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
            Self::link(&mut nodes, parent, child, before);
        }
        self.settle(child);
    }
}

impl TreeSink for Counter {
    type Handle = Handle;
    type Output = ();
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) {}

    fn parse_error(&self, _msg: std::borrow::Cow<'static, str>) {}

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
        self.element(name, &flags)
    }

    fn create_comment(&self, _text: StrTendril) -> Handle {
        self.other()
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Handle {
        self.other()
    }

    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.clock();
        if let NodeOrText::AppendNode(child) = child {
            self.attach(parent.id, child.id, NONE);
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

    fn append_before_sibling(&self, sibling: &Handle, new_node: NodeOrText<Handle>) {
        self.clock();
        let NodeOrText::AppendNode(node) = new_node else {
            return;
        };
        if !self.live(sibling.id) {
            return;
        }
        let parent = self.nodes.borrow()[sibling.id as usize].parent;
        if parent != NONE && sibling.id != node.id {
            self.attach(parent, node.id, sibling.id);
        }
    }

    /// `<html>` or `<body>` again: `ammonia`'s document adds the attributes it
    /// does not have yet. Charged in full.
    fn add_attrs_if_missing(&self, _target: &Handle, attrs: Vec<Attribute>) {
        self.clock();
        self.charge(&attrs);
    }

    fn remove_from_parent(&self, target: &Handle) {
        self.clock();
        if self.live(target.id) {
            Self::detach(&mut self.nodes.borrow_mut(), target.id);
        }
    }

    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        self.clock();
        if !self.live(node.id) || !self.live(new_parent.id) || node.id == new_parent.id {
            return;
        }
        loop {
            let child = self.nodes.borrow()[node.id as usize].first_child;
            if child == NONE || self.stopped() {
                break;
            }
            self.attach(new_parent.id, child, NONE);
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Handle) -> bool {
        handle.integration_point
    }
}

/// Runs the tree builder over `html` as `ammonia` does, within `bounds`.
pub(super) fn run(html: &str, bounds: Bounds) -> Result<Shape, Stop> {
    run_inner(html, bounds).0
}

/// [`run`], and the nodes the sink recorded (the document included) and
/// created (dead ones included) by the time it stopped.
#[cfg(test)]
pub(super) fn run_measured(html: &str, bounds: Bounds) -> (Result<Shape, Stop>, usize, usize) {
    run_inner(html, bounds)
}

fn run_inner(html: &str, bounds: Bounds) -> (Result<Shape, Stop>, usize, usize) {
    let mut parser = html5ever::parse_fragment(
        Counter::new(bounds),
        html5ever::ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("div")),
        vec![],
        false,
    );
    let measured = |sink: &Counter, result| (result, sink.nodes.borrow().len(), sink.created.get());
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
            return measured(sink, Err(why));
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
        }),
    };
    measured(sink, result)
}
