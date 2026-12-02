// Names for the prototype's parts. measure.mjs gives every element the first name whose selector it
// matches, so the more specific selectors come first. The names are the keys the app is diffed by.
export const COMPONENTS = [
  ['window', '.win'], ['content card', '.content'], ['pane', '.pane'], ['side panel', '.panel'],
  ['sidebar', '.nav'], ['sidebar head', '.nav-head'], ['traffic light', '.lights i'], ['traffic lights', '.lights'],
  ['brand', '.brand'], ['sidebar search', '.nav-search'], ['sidebar search field', '.nav-search .field'],
  ['sidebar list', '.nav-list'], ['sidebar foot', '.nav-foot'], ['shelf', '.shelf'], ['section label', '.sect'],
  ['sidebar row', '.nrow.t'], ['plain row', '.nrow'], ['two-line row', '.trow'], ['row actions', '.acts'],
  ['project tag', '.ptag'], ['age', '.age'], ['status mark', '.mk'], ['status dot', '.dt'], ['usage ring', '.ringm'],
  ['undo bar', '.undo'], ['undo button', '.undo button'],
  ['title bar', '.head'], ['crumb', '.crumb'], ['title', '.head .title'],
  ['transcript scroll', '.pane>.scroll'], ['transcript', '.tx'], ['prompt turn', '.turn'], ['prompt bubble', '.bubble'],
  ['hover row', '.hact'], ['worked fold', '.worked'], ['work head', '.whead'], ['work', '.work'],
  ['thought', '.thought'], ['live row', '.liverow'], ['orbs', '.orbs'], ['shimmer text', '.shim'], ['streamed word', '.w'],
  ['subagent row', '.arow2'], ['step row', '.srow'], ['step list body', '.sbody.list'], ['step body', '.sbody'],
  ['step output', '.out'], ['step diff', '.sdiff'], ['thinking text', '.tht'], ['steps', '.steps'],
  ['next steps', '.wrapup'], ['finish', '.fin'], ['answer', '.ans'], ['note', '.note'],
  ['code block', '.code'], ['code head', '.chead'], ['table', '.tbl'], ['file chip', '.fchip'], ['fail strip', '.fail'],
  ['ask card', '.ask'], ['option', '.opt'], ['radio', '.radio'],
  ['composer menu', '.cmenu'], ['composer wrap', '.composer-wrap'], ['composer', '.composer'], ['queued strip', '.queued'],
  ['composer input', '.input'], ['caret', '.caret'], ['composer foot', '.cfoot'], ['send', '.send'],
  ['attachment tray', '.tray'], ['cite tray', '.cites'], ['chip', '.chip'], ['chip preview', '.mini'], ['thumbnail', '.thumb'],
  ['remove badge', '.rm'],
  ['primary button', '.btn.pri'], ['quiet button', '.btn.quiet'], ['button', '.btn'], ['enter button', '.enter'],
  ['icon button', '.ib'], ['picker', '.pick'], ['key cap', '.cap'], ['kbd', '.kbd'], ['count pill', '.pill'],
  ['provider badge', '.prov'], ['tile', '.tile'], ['toggle', '.toggle'], ['meter', '.meter'], ['meter fill', '.meter i'],
  ['panel tabs', '.tabs'], ['tab', '.tab'], ['group list', '.groups'], ['group header', '.gh'], ['group row', '.gr'],
  ['file row', '.frow'], ['diff', '.diff'], ['terminal', '.term'], ['browser page', '.page'], ['annotation', '.anno'],
  ['reader', '.reader'], ['review comment', '.cmt'],
  ['popover', '.pop'], ['menu header', '.mh'], ['menu row', '.mi'], ['menu separator', '.sep'], ['model search', '.msearch'],
  ['usage row', '.urow'], ['details card', '.dcard'], ['lineage row', '.lrow'], ['find bar', '.find'], ['find mark', 'mark'],
  ['cite pill', '.citepill'], ['cite popover', '.citepop'], ['scroll to end', '.toend'], ['toast', '.toast'],
  ['dialog veil', '.veil'], ['settings sheet', '.sheet'], ['setting row', '.set'], ['setting icon', '.set .ico'],
  ['palette', '.palette'], ['palette query', '.palette .q'],
  ['lightbox veil', '.lb-veil'], ['lightbox image', '.lb-img'], ['lightbox caption', '.lb-cap'],
  ['factory columns', '.cols'], ['factory column', '.col6'], ['task card', '.task'], ['filter tab', '.ftab'],
  ['pr list', '.plist'], ['pr group', '.pgh'], ['pr row', '.prrow'],
  ['empty state', '.empty'], ['empty heading', '.ask-h'], ['hero', '.hero'], ['wordmark', '.hero h1'],
  ['doc page', '.doc'], ['art canvas', 'canvas[data-f]'], ['icon', 'svg.i'],
];

// Element boxes recorded per state so app bounds can be compared numerically. First visible match.
export const LANDMARKS = {
  window: '.win', sidebar: '.nav', 'sidebar head': '.nav-head', 'sidebar search': '.nav-search',
  'sidebar list': '.nav-list', 'sidebar foot': '.nav-foot', 'content card': '.content', pane: '.pane',
  'title bar': '.head', 'transcript scroll': '.pane>.scroll', 'transcript column': '.tx',
  'composer wrap': '.composer-wrap', composer: '.composer', 'composer input': '.input', 'composer foot': '.cfoot',
  send: '.send', 'side panel': '.panel', 'panel tabs': '.panel .tabs', reader: '.reader', popover: '#pop',
  'composer menu': '.cmenu', 'details card': '.dcard', 'find bar': '.find', 'dialog veil': '.veil',
  'settings sheet': '.sheet', palette: '.palette', toast: '.toast', 'lightbox image': '.lb-img', 'undo bar': '.undo',
  'cite pill': '#citepill', 'cite popover': '#citepop', 'scroll to end': '#toend:not([hidden])', wordmark: '.hero h1',
  'enter button': '.enter', 'ask card': '.ask', 'empty heading': '.ask-h', 'next steps': '.wrapup',
};

// Every instance of these is recorded per state.
export const ROW_TYPES = ['sidebar row', 'plain row', 'shelf', 'step row', 'subagent row', 'menu row', 'tab', 'button',
  'primary button', 'picker', 'icon button', 'chip', 'group header', 'group row', 'file row', 'pr row', 'task card',
  'factory column', 'option', 'prompt bubble', 'worked fold', 'lineage row', 'setting row', 'key cap', 'file chip'];

// Hover and press are read by forcing the pseudo-class on one element and finishing its transitions.
export const HOVERS = [
  ['button', 'thread', '.wrapup .btn:not(.pri)'], ['primary button', 'thread', '.wrapup .btn.pri'],
  ['quiet button', 'rich', '.chead .btn.quiet'], ['icon button', 'thread', '.head .ib[aria-pressed=false]'],
  ['send', 'thread', '.send'], ['sidebar row', 'thread', '.nav-list > .nrow.t:nth-child(3)'],
  ['shelf', 'thread', '.shelf'], ['picker', 'thread', '.cfoot .pick'], ['tab', 'thread', '.panel .tab[aria-selected=false]'],
  ['group row', 'thread', '.panel .gr'], ['worked fold', 'thread', '.worked'], ['step row', 'steps', '.steps > .srow[data-step]'],
  ['subagent row', 'agents', '.arow2'], ['file chip', 'rich', '.fchip'], ['menu row', 'pop-attach', '#pop .mi'],
  ['option', 'question', '.opt[aria-checked=false]'], ['enter button', 'launch', '.enter'], ['file row', 'tab-changes', '.panel .frow'],
  ['pr row', 'prs', '.prrow'], ['task card', 'factory', '.task'], ['lineage row', 'details', '.lrow'],
  ['plain row', 'board', '.empty .nrow'], ['crumb', 'agent', '.crumb'],
];
export const PRESSES = [
  ['button', 'thread', '.wrapup .btn:not(.pri)'], ['primary button', 'thread', '.wrapup .btn.pri'],
  ['icon button', 'thread', '.head .ib[aria-pressed=false]'], ['send', 'thread', '.send'], ['enter button', 'launch', '.enter'],
];
