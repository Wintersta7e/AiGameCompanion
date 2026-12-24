<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { on as onEvent } from 'svelte/events';
  import { invoke, Channel } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { hashHue, recallAccent } from '../utils/accent';
  import {
    chatNoticeText,
    chatViewAction,
    recapOffer,
    SAVE_STATUS_TOOLTIP,
    saveStatusText,
    type ChatView,
    type SaveState,
    type SavedExchange,
  } from '../utils/chat';
  import { formatLastPlayed } from '../utils/format';
  import {
    SEARCH_MAY_BE_SENT,
    searchSwitch,
    shownAnswer,
    type SearchReport,
    type SearchSupport,
  } from '../utils/search';
  import { ANOTHER_HINT_TURN, FULL_ANSWER_TURN, showHintChips } from '../utils/hints';
  import { sendsQuestion } from '../utils/keys';
  import { ownKeyOf } from '../utils/overlay-input';
  import { unsavedPick } from '../utils/pick';
  import { PROVIDERS, modelName, type ModelNames, type Provider } from '../stores/companion.svelte';
  import type { LauncherSettings } from '../settings';
  import Markdown from './Markdown.svelte';
  import SageOrb from './SageOrb.svelte';
  import SearchSources from './SearchSources.svelte';
  import {
    NO_SHOT,
    afterSend,
    drawFailed,
    drawn,
    heldShot,
    received,
    replaced,
    sendBlocked,
    sendableShot,
    takeFailed,
    taking,
    translatePreview,
    type HotkeyAction,
    type HotkeyTake,
    type ShotHeld,
    type ShotInfo,
    type ShotSlot,
    type ShotState,
  } from '../utils/shots';

  type GameInfo = {
    hwnd: number;
    pid: number;
    exe: string;
    title: string;
    name: string;
    linked: boolean;
    accent?: string;
  } | null;
  interface Availability extends ModelNames, SearchSupport {
    gemini: boolean;
    claude: boolean;
    openai: boolean;
    gemini_fallback_model: string;
  }
  type SageKind = 'chunk' | 'done' | 'error';
  interface SageEvent {
    kind: SageKind;
    requestId: number;
    conversationId: number;
    // The number of the chat on screen the request was admitted for.
    displayGeneration: number;
    text?: string;
    message?: string;
    // Whether the finished answer was saved.
    save?: SaveState;
    search?: SearchReport;
  }
  interface Msg {
    role: 'user' | 'assistant';
    content: string;
    model?: string;
    screenshot?: boolean;
    // The sent screenshot, chip-sized; absent when none was sent.
    thumb?: ImageBitmap;
    streaming?: boolean;
    // Set only when the answer finished ("done"); stopped and failed ones never are.
    complete?: boolean;
    // When a complete answer finished, in ms since the epoch: when it was saved
    // for a loaded one.
    completedAt?: number;
    // Set once the answer is too long or too slow to format; it then stays plain text.
    plain?: boolean;
    // Why the answer failed; shown on its own line, never part of `content`.
    error?: string;
    // Asked with hints first on; the follow-up chips show only after such an answer.
    hinted?: boolean;
    // Went out with search on, so a search may have been sent before it ended.
    searching?: boolean;
    // What the search of a finished answer did; absent when asked without one.
    search?: SearchReport | undefined;
  }

  const PROVIDER_ORDER: Provider[] = ['gemini', 'claude', 'openai'];
  // Said before the first question, and behind the title bar's "AI" from then on.
  const AI_NOTE = 'Sage is an AI, and its answers can be wrong.';
  const SUGGESTIONS = ['Where do I go next?', "What's this enemy weak to?", 'Explain this screen'];
  const RECAP_QUESTION = 'Where was I?';

  let game = $state<GameInfo>(null);
  let availability = $state<Availability>({
    gemini: false,
    claude: false,
    openai: false,
    gemini_model: '',
    gemini_fallback_model: '',
    claude_model: '',
    openai_model: '',
    can_search: [],
    cannot_search: '',
  });
  let provider = $state<Provider>('gemini');
  let savedProvider: Provider | null = null;
  const pick = unsavedPick<Provider>();
  let dropdownOpen = $state(false);
  let tab = $state<'chat' | 'translate'>('chat');
  // The chat screenshot: taken by the image button, shown above the input, and
  // sent with the next question only once it is drawn.
  let chatShot = $state.raw<ShotState>(NO_SHOT);
  let chatCanvas = $state<HTMLCanvasElement | null>(null);
  // The drawn preview; freed whenever its shot is replaced, removed or sent.
  let chatBitmap = $state.raw<ImageBitmap | null>(null);
  // The translate screenshot: taken by the translate button, shown above it,
  // and translated only once it is drawn. It stays shown after it is sent.
  let translateShot = $state.raw<ShotState>(NO_SHOT);
  let translateCanvas = $state<HTMLCanvasElement | null>(null);
  let translateBitmap = $state.raw<ImageBitmap | null>(null);
  let shotSeq = 0;
  // Per slot, the last take a capture hotkey started; its result arrives as
  // `shot-held` with the same take number. Rust numbers takes from 1.
  const hotkeyTake: Record<ShotSlot, HotkeyTake> = {
    chat: { seq: 0, take: 0 },
    translate: { seq: 0, take: 0 },
  };
  // Hints first: answers to progress questions start as a nudge. Each send
  // carries the value shown here, whatever the saved setting says.
  let hintsFirst = $state(true);
  // Whether questions may search the web, as the user chose it. What goes out
  // is `webSwitch.on`: a provider that cannot search leaves the choice alone.
  let webSearch = $state(false);
  let prompt = $state('');
  let asking = $state(false);
  // Saving turned on or off while an answer streams: the chat reloads once the
  // answer ends. Reloading now would replace the chat and drop the answer, and
  // one asked with saving off is never written, so it would be lost.
  let reloadWhenAnswered = $state(false);
  $effect(() => {
    if (!reloadWhenAnswered || asking) {
      return;
    }

    reloadWhenAnswered = false;
    void reloadChat();
  });
  let messages = $state<Msg[]>([]);
  // The saved chat on screen: Rust's number for it (0 = none), and whether it
  // has arrived -- nothing is sent before it has.
  let displayGeneration = 0;
  let chatReady = $state(false);
  // When the recap offer was last checked: as a chat is shown and as an answer
  // completes, never by a timer.
  let offerCheckedAt = $state(0);
  // Whether the chat on screen is saved; null until it arrives.
  let saveState = $state<SaveState | null>(null);
  // Only the latest load_chat or clear_chat call applies its result.
  let chatLoadSeq = 0;
  // Why New chat did not clear the saved chat; shown above the messages until
  // another chat is shown or a question is sent.
  let chatNotice = $state('');
  // The answer whose Copy just succeeded, by index; -1 for none.
  let copiedIndex = $state(-1);

  let inputEl = $state<HTMLInputElement | null>(null);
  let translateBtn = $state<HTMLButtonElement | null>(null);
  let msglistEl = $state<HTMLDivElement | null>(null);

  let translateText = $state('');
  let translateBusy = $state(false);
  let translateError = $state('');

  const QUICK_ASK = 'What should I do next here?';

  // Plain counters (not reactive): real request ids start at 1, so 0 = "none".
  let nextRequestId = 0;
  let conversationId = 1;
  let activeRequestId = 0;
  let streamIndex = -1;
  let savedProviderLoaded = false;

  const available = $derived(PROVIDER_ORDER.filter((p) => availability[p]));
  const meta = $derived(PROVIDERS[provider]);
  const providerText = $derived(
    availability[provider] ? meta.label : `${meta.label} — not available`,
  );
  // The model each provider answers with, as the backend reports it.
  const modelLabel = (p: Provider) => modelName(availability, p);
  const accent = $derived(
    game
      ? (game.accent ?? recallAccent(game.name) ?? hashHue(game.exe || game.title || 'sage'))
      : '#e0a23c',
  );
  // On the root, as the surfaces and text colors of app.css are mixed there.
  $effect(() => {
    document.documentElement.style.setProperty('--accent', accent);
  });
  // Until the first words of an answer, or the translation, are there.
  const thinking = $derived.by(() => {
    const last = messages.at(-1);
    return translateBusy || (asking && last?.streaming === true && last.content === '');
  });
  // Nothing about a window is sent until it is linked; the backend enforces the
  // same gate, this only keeps the controls honest.
  const canSend = $derived(Boolean(game?.linked) && availability[provider] && chatReady);
  const saveStatus = $derived(saveStatusText(saveState, Boolean(game?.linked)));
  const canTakeShot = $derived(Boolean(game?.linked) && !sendBlocked(chatShot));
  // Gemini is the only provider that translates.
  const canTranslate = $derived(
    Boolean(game?.linked) && availability.gemini && !translateBusy && !sendBlocked(translateShot),
  );
  const canRetakeTranslate = $derived(
    Boolean(game?.linked) && !translateBusy && !sendBlocked(translateShot),
  );
  const webSwitch = $derived(searchSwitch(availability, provider, webSearch));
  const hintChips = $derived(showHintChips(messages, hintsFirst, asking, canSend));
  // The resume line after a break, and its recap chip.
  const recap = $derived.by(() => {
    const answers = messages.filter((m) => m.role === 'assistant' && m.complete === true);
    const times = answers.map((m) => m.completedAt ?? NaN).filter((time) => !Number.isNaN(time));
    const newestAnswerAt = times.length > 0 ? Math.max(...times) : null;
    const offer = recapOffer({
      exchanges: answers.length,
      newestAnswerAt,
      now: offerCheckedAt,
      canSend,
      asking,
    });
    return {
      ...offer,
      since: newestAnswerAt === null ? '' : new Date(newestAnswerAt).toISOString(),
    };
  });
  const askPlaceholder = $derived.by(() => {
    if (!game) return 'No game detected';
    return game.linked
      ? `Ask Sage about ${game.name || game.exe}…`
      : 'Link this window to ask Sage';
  });
  // The exe's file name, for the link control ("Link foo.exe ...").
  const exeFile = $derived(game?.exe.split(/[\\/]/u).pop() ?? '');
  // The linked window as the screenshot controls name it.
  const shotName = $derived(game ? game.name || game.exe : '');
  // A sent message's chip shows the screenshot at most twice its 24x16 box.
  const THUMB_W = 48;
  const THUMB_H = 32;

  // How far above the bottom of the chat list still counts as at the bottom.
  const FOLLOW_SLACK = 50;

  // Follow a streaming answer, but only while the user is already at the bottom
  // -- scrolling up to re-read history must not be yanked back down. The check
  // has to happen before the DOM grows, hence $effect.pre.
  $effect.pre(() => {
    // Re-runs on every appended chunk, on every new message, when an answer
    // fails (its error line sits below the text) or finishes (its sources sit
    // below it, and the status line under the input can then wrap, shrinking
    // the list) and when the hint chips show.
    const last = messages.at(-1);
    const growth =
      messages.length +
      (last?.content.length ?? 0) +
      (last?.error?.length ?? 0) +
      (last?.streaming ? 1 : 0) +
      (last?.searching ? 1 : 0) +
      (hintChips ? 1 : 0);
    const el = msglistEl;
    if (!el || growth === 0 || el.scrollHeight - el.scrollTop - el.clientHeight > FOLLOW_SLACK)
      return;
    void tick().then(() => {
      el.scrollTop = el.scrollHeight;
    });
  });

  // Where the chat list stood when it was last scrolled: null at its bottom,
  // else its scrollTop. The list is rebuilt, at its top, on every switch back
  // to the Chat tab.
  let chatScrollTop: number | null = null;

  // Svelte action: put a rebuilt chat list back where it stood. And when the
  // list gets shorter (a screenshot preview shows under it), its scroll
  // position stays fixed from the top, which would leave a list that was at
  // its bottom scrolled up and unfollowed. Keep it there.
  function keepBottom(el: HTMLDivElement) {
    el.scrollTop = chatScrollTop ?? el.scrollHeight;
    const remember = () => {
      const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= FOLLOW_SLACK;
      chatScrollTop = atBottom ? null : el.scrollTop;
    };
    const stopRemembering = onEvent(el, 'scroll', remember);
    let height = el.clientHeight;
    const observer = new ResizeObserver(() => {
      const wasAtBottom = el.scrollHeight - el.scrollTop - height <= FOLLOW_SLACK;
      if (wasAtBottom && el.clientHeight < height) el.scrollTop = el.scrollHeight;
      height = el.clientHeight;
    });
    observer.observe(el);
    return {
      destroy() {
        observer.disconnect();
        stopRemembering();
      },
    };
  }

  // Re-query availability (CLI detection can lag startup). A saved provider
  // stays selected even while it is unavailable: only the user switches. With
  // nothing saved, start on the first available one.
  async function refreshProviders() {
    try {
      availability = await invoke<Availability>('available_providers');
    } catch {
      return;
    }
    const fallback = available[0];
    if (savedProvider) provider = savedProvider;
    else if (fallback && !availability[provider]) provider = fallback;
  }

  async function selectProvider(p: Provider) {
    provider = p;
    savedProvider = p;
    pick.picked(p);
    dropdownOpen = false;
    try {
      await invoke('set_active_provider', { provider: p });
      pick.saved();
    } catch {
      /* selection still applies for this session */
    }
  }

  // The switch applies at once and to every later send, even when the backend
  // refuses to remember it (a read-only state file), like a provider pick.
  async function toggleHints() {
    const on = !hintsFirst;
    hintsFirst = on;
    try {
      await invoke('set_hints_first', { on });
    } catch {
      /* the choice still applies for this session */
    }
  }

  async function toggleSearch() {
    if (!webSwitch.able) return;
    const on = !webSearch;
    webSearch = on;
    try {
      await invoke('set_web_search', { on });
    } catch {
      /* the choice still applies for this session */
    }
  }

  async function newChat() {
    const inflight = asking ? activeRequestId : 0;
    // Reset synchronously first so a Send fired during the cancel IPC gap cannot
    // be clobbered by a post-await state reset.
    activeRequestId = 0;
    asking = false;
    conversationId += 1;
    removeShot('chat');
    for (const m of messages) m.thumb?.close();
    messages = [];
    copiedIndex = -1;
    prompt = '';
    // The saved chat on screen is deleted too; nothing is sent until the
    // emptied chat arrives. A later show or link makes the result stale.
    const shown = chatReady && game?.linked ? game : null;
    const seq = shown ? (chatLoadSeq += 1) : 0;
    const generation = displayGeneration;
    if (shown) {
      chatReady = false;
      // No chat is on screen now, so a chat that was kept is shown again in full.
      displayGeneration = 0;
    }
    if (inflight !== 0) {
      try {
        await invoke('cancel_sage', { requestId: inflight });
      } catch {
        /* best effort */
      }
    }
    if (!shown) return;
    const stale = () => seq !== chatLoadSeq || game?.hwnd !== shown.hwnd || game.pid !== shown.pid;
    try {
      const view = await invoke<ChatView>('clear_chat', { displayGeneration: generation });
      if (!stale()) await applyView(view);
    } catch (err) {
      if (stale()) return;
      // Show the chat as it is, then why it was not cleared.
      await reloadChat();
      chatNotice = String(err);
    }
  }

  function dropShot(id: number) {
    void invoke('drop_shot', { id }).catch(() => {
      /* the next hide drops it anyway */
    });
  }

  function shotOf(slot: ShotSlot): ShotState {
    return slot === 'chat' ? chatShot : translateShot;
  }

  function setShot(slot: ShotSlot, next: ShotState) {
    if (slot === 'chat') chatShot = next;
    else translateShot = next;
  }

  // A new take starts in `slot`. A translation shown belongs to the shot
  // being replaced, so it goes with it.
  function startTaking(slot: ShotSlot, seq: number) {
    setBitmap(slot, null);
    setShot(slot, taking(seq));
    if (slot !== 'translate') {
      return;
    }

    translateText = '';
    translateError = '';
  }

  // Replace a slot's drawn preview, freeing the old one.
  function setBitmap(slot: ShotSlot, bitmap: ImageBitmap | null) {
    if (slot === 'chat') {
      chatBitmap?.close();
      chatBitmap = bitmap;
    } else {
      translateBitmap?.close();
      translateBitmap = bitmap;
    }
  }

  // Remove: the slot's held shot is dropped and the slot is empty again.
  function removeShot(slot: ShotSlot) {
    const state = shotOf(slot);
    if ('info' in state) dropShot(state.info.id);
    setBitmap(slot, null);
    setShot(slot, NO_SHOT);
  }

  // Draw `bitmap` at its own size; CSS scales the canvas, aspect kept.
  function paint(canvas: HTMLCanvasElement, bitmap: ImageBitmap): boolean {
    const context = canvas.getContext('2d');
    if (!context) return false;
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    context.drawImage(bitmap, 0, 0);
    return true;
  }

  // Svelte action: a chip thumbnail or a preview. A canvas is recreated each
  // time its tab is shown again, so it paints its bitmap on every mount.
  function showBitmap(canvas: HTMLCanvasElement, bitmap: ImageBitmap | null) {
    if (bitmap) paint(canvas, bitmap);
    return {
      update(next: ImageBitmap | null) {
        if (next) paint(canvas, next);
      },
    };
  }

  // Take (or retake) a slot's screenshot. Nothing is sent: it is shown and
  // goes with the next question or translation.
  async function takeShot(slot: ShotSlot) {
    if (!game?.linked || sendBlocked(shotOf(slot))) return;
    const seq = (shotSeq += 1);
    startTaking(slot, seq);
    let info: ShotInfo | null;
    try {
      info = await invoke<ShotInfo | null>('take_shot', { slot, editRegion: false });
    } catch (err) {
      setShot(slot, takeFailed(shotOf(slot), seq, String(err)));
      return;
    }
    if (!info) {
      // A capture hotkey's take replaced it; that one is shown instead.
      setShot(slot, replaced(shotOf(slot), seq));
      return;
    }
    const next = received(shotOf(slot), info, seq);
    if (next === shotOf(slot)) {
      // Replaced or reset while it was taken: nothing will show it.
      dropShot(info.id);
      return;
    }
    setShot(slot, next);
    await drawShot(slot, info.id);
  }

  // Fetch the held shot `id` and draw it into the slot's preview.
  async function drawShot(slot: ShotSlot, id: number) {
    let bitmap: ImageBitmap;
    try {
      const png = await invoke<ArrayBuffer>('shot_png', { id });
      bitmap = await createImageBitmap(new Blob([png], { type: 'image/png' }));
    } catch (err) {
      dropShot(id);
      setShot(slot, drawFailed(shotOf(slot), id, String(err)));
      return;
    }
    await tick();
    if (drawn(shotOf(slot), id) === shotOf(slot)) {
      // Replaced or reset while it loaded.
      bitmap.close();
      return;
    }
    // A tab switch unmounts the other tab's canvas; showBitmap paints the
    // preview when that tab shows again, so only a canvas that cannot paint
    // fails the shot.
    const canvas = slot === 'chat' ? chatCanvas : translateCanvas;
    if (canvas && !paint(canvas, bitmap)) {
      bitmap.close();
      dropShot(id);
      setShot(slot, drawFailed(shotOf(slot), id, 'the preview could not be drawn'));
      return;
    }
    setBitmap(slot, bitmap);
    setShot(slot, drawn(shotOf(slot), id));
  }

  // A capture hotkey already took the screenshot; it shows up as `shot-held`.
  function hotkeyTaking(slot: ShotSlot, take: number) {
    const seq = (shotSeq += 1);
    hotkeyTake[slot] = { seq, take };
    startTaking(slot, seq);
  }

  // A hotkey's take finished: show it as a button take would be shown.
  async function onShotHeld(held: ShotHeld) {
    const { slot } = held;
    const next = heldShot(shotOf(slot), held, hotkeyTake[slot]);
    if (next === shotOf(slot)) {
      // A newer take or a reset since the hotkey: nothing will show it.
      if (held.shot) dropShot(held.shot.id);
      return;
    }
    setShot(slot, next);
    if (held.shot) await drawShot(slot, held.shot.id);
    if (slot !== 'translate') {
      return;
    }

    // The button was disabled while the screenshot was taken.
    await tick();
    focusTranslate();
  }

  // Focus Translate for the hotkey. The ring is asked for: after a mouse click
  // the browser hides it, and then nothing shows that Enter translates.
  function focusTranslate() {
    translateBtn?.focus({ focusVisible: true });
  }

  // The chip's image: the preview scaled into THUMB_W x THUMB_H. The full
  // bitmap is freed either way.
  async function makeThumb(full: ImageBitmap): Promise<ImageBitmap | null> {
    const scale = Math.min(THUMB_W / full.width, THUMB_H / full.height, 1);
    try {
      return await createImageBitmap(full, {
        resizeWidth: Math.max(1, Math.round(full.width * scale)),
        resizeHeight: Math.max(1, Math.round(full.height * scale)),
        resizeQuality: 'medium',
      });
    } catch {
      return null;
    } finally {
      full.close();
    }
  }

  function onWindowPointerDown(event: PointerEvent) {
    if (!dropdownOpen) return;
    const target = event.target as HTMLElement;
    if (!target.closest('.provider-pill') && !target.closest('.dropdown')) {
      dropdownOpen = false;
    }
  }

  // A saved exchange as the chat shows it: the question, with the chip of a
  // sent screenshot (never the image), and its finished answer.
  const savedMessages = (exchange: SavedExchange): Msg[] => [
    { role: 'user', content: exchange.question, screenshot: exchange.screenshot },
    {
      role: 'assistant',
      content: exchange.answer,
      complete: true,
      completedAt: Date.parse(exchange.savedAt),
      model: exchange.model || modelLabel(exchange.provider),
      search: exchange.search,
    },
  ];

  // Another chat, or none, takes the place of the one on screen.
  function replaceMessages(exchanges: SavedExchange[]) {
    for (const m of messages) m.thumb?.close();
    messages = exchanges.flatMap((exchange) => savedMessages(exchange));
    asking = false;
    activeRequestId = 0;
    // A late answer or thumbnail of the chat replaced here must not land in this one.
    conversationId += 1;
    copiedIndex = -1;
    chatNotice = '';
    // Another chat opens at its latest message.
    chatScrollTop = null;
  }

  // Show the chat `load_chat` returned for the window on screen. The chat
  // already shown only updates its status: its messages, and where the list
  // is scrolled, stay as they are.
  async function applyView(view: ChatView | null) {
    const action = chatViewAction(displayGeneration, view);
    if (action !== 'status') replaceMessages(view?.exchanges ?? []);
    // A chat kept as a copy says so once, whichever way its view applied.
    if (view?.notice) chatNotice = chatNoticeText(view.notice);
    displayGeneration = view?.displayGeneration ?? 0;
    chatReady = view !== null;
    saveState = view?.save ?? null;
    offerCheckedAt = Date.now();
    await tick();
    if (action !== 'status' && msglistEl) msglistEl.scrollTop = msglistEl.scrollHeight;
    // The input was disabled until the chat arrived, so a focus at the show
    // did not take; a staged quick ask must still send on Enter.
    if (tab === 'chat' && document.activeElement === document.body) inputEl?.focus();
  }

  // Load the chat of the window on screen, on every show and after a link. A
  // window that is not linked shows no chat.
  async function reloadChat() {
    const seq = (chatLoadSeq += 1);
    const shown = game;
    if (!shown?.linked) {
      await applyView(null);
      return;
    }
    let view: ChatView | null = null;
    try {
      view = await invoke<ChatView | null>('load_chat', { hwnd: shown.hwnd, pid: shown.pid });
    } catch {
      /* a chat that cannot be loaded shows as none */
    }
    // A later show or link, or another window, makes this result stale.
    if (seq !== chatLoadSeq || game?.hwnd !== shown.hwnd || game.pid !== shown.pid) return;
    await applyView(view);
  }

  // The chat screenshot as a question takes it: only a drawn one goes, and its
  // preview becomes the chip's thumbnail.
  function claimChatShot() {
    const shotId = sendableShot(chatShot);
    const full = shotId === null ? null : chatBitmap;
    if (full) chatBitmap = null;
    chatShot = afterSend(chatShot);
    return { shotId, thumb: full ? makeThumb(full) : null };
  }

  function failAnswer(bubble: Msg | undefined, why: string) {
    if (bubble) {
      bubble.error = why;
      bubble.streaming = false;
    }
    asking = false;
  }

  // One event of a request, for its answer at `idx` in the conversation `convo`.
  function onSageEvent(event: SageEvent, idx: number, convo: number) {
    // An event for another chat than the one on screen is dropped; when it
    // is the running request's, the chat on screen is stale, so reload it.
    if (event.displayGeneration !== displayGeneration) {
      if (event.requestId === activeRequestId) void reloadChat();
      return;
    }
    // Ignore output from a superseded request or cleared conversation.
    if (event.requestId !== activeRequestId || event.conversationId !== convo) return;
    const bubble = messages[idx];
    if (!bubble) return;
    if (event.kind === 'chunk') {
      bubble.content += event.text ?? '';
    } else if (event.kind === 'done') {
      bubble.streaming = false;
      bubble.complete = true;
      bubble.completedAt = Date.now();
      bubble.search = event.search;
      offerCheckedAt = bubble.completedAt;
      asking = false;
      if (event.save) saveState = event.save;
    } else {
      failAnswer(bubble, event.message ?? 'Unknown error');
    }
  }

  // A recap answers from the chat alone.
  const searches = (isRecap: boolean) => webSwitch.on && !isRecap;

  // Send a question, or a recap of the chat so far; Rust adds the saved chat
  // as its history.
  async function send({ text, recap: isRecap = false }: { text?: string; recap?: boolean } = {}) {
    const question = (text ?? prompt).trim();
    if (!question || asking || !canSend || (!isRecap && sendBlocked(chatShot))) return;

    const id = (nextRequestId += 1);
    const convo = conversationId;
    const search = searches(isRecap);
    activeRequestId = id;
    chatNotice = '';
    // A recap leaves the held screenshot as it is.
    const { shotId, thumb } = isRecap ? { shotId: null, thumb: null } : claimChatShot();

    messages = [
      ...messages,
      { role: 'user', content: question },
      {
        role: 'assistant',
        content: '',
        model: modelLabel(provider),
        streaming: true,
        hinted: hintsFirst && !isRecap,
      },
    ];
    const idx = messages.length - 1;
    streamIndex = idx;
    // A chip sends its own text: a draft the user is typing stays.
    if (text === undefined) prompt = '';
    asking = true;

    // The chip says whether the screenshot went: `ask_sage` returns whether
    // the request started, and so whether its screenshot was claimed, so a
    // failed or stopped answer still shows the chip. A thumbnail that
    // arrives after New chat is freed.
    const asked = messages[idx - 1];
    // A refused question reached no one, so no search can have gone out.
    const answer = messages[idx];
    const settleStart = (sent: boolean) => {
      if (answer) answer.searching = sent && search;
      if (sent && asked && thumb) asked.screenshot = true;
      void thumb?.then((bitmap) => {
        if (sent && asked && bitmap && convo === conversationId) asked.thumb = bitmap;
        else bitmap?.close();
      });
    };

    const channel = new Channel<SageEvent>((event) => {
      onSageEvent(event, idx, convo);
    });

    try {
      // A refused request reports why on the channel, as its one error.
      const started = await invoke('ask_sage', {
        requestId: id,
        conversationId: convo,
        provider,
        channel,
        question,
        shotId,
        search,
        hints: hintsFirst,
        recap: isRecap,
      });
      settleStart(started === true);
    } catch (err) {
      settleStart(false);
      // Same guard as the channel handler: a rejection that lands after New chat
      // or a newer Send must not write into the current conversation's bubble.
      if (id !== activeRequestId || convo !== conversationId) return;
      failAnswer(messages[idx], String(err));
    }
  }

  async function stop() {
    if (!asking) return;
    const id = activeRequestId;
    activeRequestId = 0;
    asking = false;
    const streamed = messages[streamIndex];
    if (streamed) streamed.streaming = false;
    try {
      await invoke('cancel_sage', { requestId: id });
    } catch {
      /* best effort */
    }
  }

  function onKeydown(event: KeyboardEvent) {
    if (!sendsQuestion(event)) {
      return;
    }

    event.preventDefault();
    void send();
  }

  let panelEl = $state<HTMLDivElement | null>(null);

  // The panel slides in on every show. It starts half visible: the window is
  // already on screen when the backend says so.
  function arrive() {
    if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    panelEl?.animate(
      [
        { opacity: 0.3, transform: 'translateX(28px) scale(0.985)' },
        { opacity: 1, transform: 'none' },
      ],
      { duration: 380, easing: 'cubic-bezier(0.16, 1, 0.3, 1)' },
    );
  }

  async function hideOverlay() {
    // Go through the backend: it hands focus back to the game, which a bare
    // window.hide() skips.
    try {
      await invoke('hide_overlay');
    } catch {
      /* command may not exist in preview */
    }
  }

  async function linkGame() {
    const shown = game;
    if (!shown) return;
    let linked: GameInfo = null;
    try {
      linked = await invoke<GameInfo>('link_game', { hwnd: shown.hwnd, pid: shown.pid });
    } catch {
      /* the window stays unlinked */
    }
    // An overlay-status may have replaced the target while the call was in
    // flight: the result applies only to the window it was asked for.
    if (!linked || game?.hwnd !== shown.hwnd || game.pid !== shown.pid) return;
    game = linked;
    await reloadChat();
    await tick();
    inputEl?.focus();
  }

  // With a drawn screenshot, translate exactly that one; without one, the same
  // button takes a screenshot and sends nothing.
  async function runTranslate() {
    if (!canTranslate) return;
    const shotId = sendableShot(translateShot);
    if (shotId === null) {
      await takeShot('translate');
      // The button was disabled while the screenshot was taken.
      await tick();
      translateBtn?.focus();
      return;
    }
    translateShot = afterSend(translateShot);
    translateBusy = true;
    translateError = '';
    // The translate hotkey can show a newer screenshot while this one is
    // translated; the result then belongs to a shot no longer on screen.
    const stillShown = () => translateShot.kind === 'sent' && translateShot.info.id === shotId;
    try {
      const res = await invoke<{ text: string; cut_short: string | null }>('translate_screen', {
        shotId,
      });
      if (!stillShown()) return;
      translateText = res.text;
      // A translation cut short keeps its text with the reason under it.
      translateError = res.cut_short ?? '';
    } catch (err) {
      if (!stillShown()) return;
      translateError = String(err);
      translateText = '';
    } finally {
      translateBusy = false;
    }
  }

  // The hotkey stages the question with its screenshot: nothing is sent, and
  // no answer in progress is cancelled, until the user presses Enter or clicks.
  // A draft the user is typing is kept; the preset fills only an empty field.
  async function runQuickAsk() {
    tab = 'chat';
    if (prompt.trim() === '') prompt = QUICK_ASK;
    await tick();
    inputEl?.focus();
  }

  // Stopped before its first word: without a word of its own the bubble is empty.
  const stoppedEmpty = (m: Msg) =>
    !m.streaming && !m.complete && m.error === undefined && m.content.trim() === '';

  // A finished or stopped answer with text can be copied.
  const copyable = (m: Msg) => !m.streaming && m.content.trim() !== '';

  // Copies the answer as it arrived, Markdown included: never the error line or
  // the rendered text. "Copied" shows only once the clipboard took it.
  async function copyAnswer(text: string, index: number) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      return;
    }
    copiedIndex = index;
    setTimeout(() => {
      if (copiedIndex === index) copiedIndex = -1;
    }, 1500);
  }

  async function copyTranslation() {
    if (!translateText) return;
    try {
      await navigator.clipboard.writeText(translateText);
    } catch {
      /* clipboard may be unavailable */
    }
  }

  // Read the saved provider: at mount, and again whenever a window announces a
  // provider change (a choice made in the launcher, a key saved in Settings,
  // CLI detection finishing).
  async function loadSavedProvider() {
    try {
      const settings = await invoke<LauncherSettings>('get_settings');
      // The saved provider is kept even when unavailable. An empty value (a
      // new install, nothing picked yet) or an unknown one (a hand-edited
      // state file) is no saved provider, so the first available one is used.
      const saved = settings.active_provider;
      savedProvider = pick.after(ownKeyOf(PROVIDERS, saved));
    } catch {
      /* defaults apply */
    }
    savedProviderLoaded = true;
    await refreshProviders();
  }

  // The switches, read once, at mount. Re-reading them on a provider change
  // would put back a value the backend refused to store, and the panel would
  // then show one value while the last send used another.
  async function loadSwitches() {
    try {
      const settings = await invoke<LauncherSettings>('get_settings');
      if (typeof settings.hints_first === 'boolean') hintsFirst = settings.hints_first;
      if (typeof settings.web_search === 'boolean') webSearch = settings.web_search;
    } catch {
      /* the default applies */
    }
  }

  onMount(() => {
    // Only the overlay window mounts this; keep its surface transparent.
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';

    void loadSavedProvider();
    void loadSwitches();

    const listeners = [
      listen<GameInfo>('overlay-status', (event) => {
        // A show: the backend dropped every held screenshot at the hide before.
        setBitmap('chat', null);
        chatShot = NO_SHOT;
        setBitmap('translate', null);
        translateShot = NO_SHOT;
        // The translation shown belonged to that dropped shot, maybe another game's.
        translateText = '';
        translateError = '';
        game = event.payload;
        arrive();
        void reloadChat();
        // The overlay just became visible: CLI detection has had time to finish.
        if (savedProviderLoaded) void refreshProviders();
        // The window is shown and hidden, never remounted, so the input has to
        // be focused on every show -- the Rust side only focuses the window.
        // Wait for the DOM: `game` above flips canSend, and a still-disabled
        // input silently refuses focus.
        void tick().then(() => inputEl?.focus());
      }),
      listen('target-window-closed', () => {
        // The window this panel names was found closed, so nothing may use it.
        game = null;
      }),
      listen('providers-changed', () => {
        void loadSavedProvider();
      }),
      listen('saved-chats-changed', () => {
        if (asking) reloadWhenAnswered = true;
        else void reloadChat();
      }),
      listen<HotkeyAction>('translate-request', (event) => {
        // Stage only: Enter on the focused button, or a click, runs it.
        tab = 'translate';
        if (event.payload.take !== null) hotkeyTaking('translate', event.payload.take);
        void tick().then(focusTranslate);
      }),
      listen<HotkeyAction>('quick-ask', (event) => {
        if (event.payload.take !== null) hotkeyTaking('chat', event.payload.take);
        void runQuickAsk();
      }),
      listen<ShotHeld>('shot-held', (event) => {
        void onShotHeld(event.payload);
      }),
    ];
    return () => {
      for (const listener of listeners)
        void listener.then((unlisten) => {
          unlisten();
        });
    };
  });
</script>

<svelte:window onpointerdown={onWindowPointerDown} />

<div class="overlay-root">
  <div bind:this={panelEl} class="panel" class:busy={thinking}>
    <!-- title bar -->
    <div class="titlebar" data-tauri-drag-region>
      <SageOrb mood={thinking ? 'busy' : 'rest'} size={32} />
      <span class="wordmark" data-tauri-drag-region>Sage</span>
      <button class="ai-tag" aria-describedby="ai-tip" type="button">AI</button>
      <div id="ai-tip" class="ai-tip" role="tooltip">{AI_NOTE}</div>
      <div class="title-actions">
        <button
          class="icon-btn renew"
          aria-label="New chat"
          onclick={newChat}
          title="New chat — deletes this game's saved chat"
          type="button"
        >
          <svg
            fill="none"
            height="18"
            stroke="currentColor"
            stroke-linecap="round"
            stroke-linejoin="round"
            stroke-width="1.7"
            viewBox="0 0 24 24"
            width="18"
          >
            <path d="M3 12a9 9 0 1 0 3-6.7L3 8" /><path d="M3 3v5h5" />
          </svg>
        </button>
        <button
          class="icon-btn hide"
          aria-label="Hide"
          onclick={hideOverlay}
          title="Hide (Ctrl+Shift+G)"
          type="button"
        >
          <svg
            fill="none"
            height="18"
            stroke="currentColor"
            stroke-linecap="round"
            stroke-linejoin="round"
            stroke-width="1.9"
            viewBox="0 0 24 24"
            width="18"
          >
            <path d="M6 9l6 6 6-6" />
          </svg>
        </button>
      </div>
    </div>

    <!-- the game: always in view, as it decides what is sent -->
    <div class="gamebar">
      <span class="game-tile" class:muted={!game} aria-hidden="true">
        {String.fromCodePoint((game ? game.name || exeFile : '').codePointAt(0) ?? 0x20)}
      </span>
      <div class="game-meta">
        {#if game?.exe}
          <span class="game-title" title={game.name || game.exe}>{game.name || game.exe}</span>
          <span class="game-exe" title={game.exe}>{game.exe}</span>
        {:else if game}
          <span class="game-title dim">This window cannot be identified</span>
          <span class="game-exe">Nothing about it is sent</span>
        {:else}
          <span class="game-title dim">No game detected</span>
          <span class="game-exe">Bring a game to the foreground</span>
        {/if}
      </div>
      {#if game?.linked}
        <span class="linked">Linked</span>
      {/if}
    </div>
    {#if game?.exe && !game.linked}
      <button class="link-btn" onclick={linkGame} title={game.exe} type="button">
        Link {exeFile} for this session
      </button>
    {/if}

    <!-- tabs + provider -->
    <div class="tabrow">
      <div class="tabs">
        <span class="tab-thumb" class:right={tab === 'translate'}></span>
        <button
          class="tab"
          class:active={tab === 'chat'}
          onclick={() => (tab = 'chat')}
          type="button"
        >
          <svg
            fill="none"
            height="14"
            stroke="currentColor"
            stroke-linecap="round"
            stroke-linejoin="round"
            stroke-width="1.7"
            viewBox="0 0 24 24"
            width="14"
          >
            <path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
          </svg>
          Chat
        </button>
        <button
          class="tab"
          class:active={tab === 'translate'}
          onclick={() => (tab = 'translate')}
          type="button"
        >
          <svg
            fill="none"
            height="14"
            stroke="currentColor"
            stroke-linecap="round"
            stroke-linejoin="round"
            stroke-width="1.7"
            viewBox="0 0 24 24"
            width="14"
          >
            <circle cx="12" cy="12" r="9" /><path
              d="M3 12h18M12 3a15 15 0 0 1 0 18M12 3a15 15 0 0 0 0 18"
            />
          </svg>
          Translate
        </button>
      </div>
      {#if tab === 'chat'}
        <button
          class="provider-pill"
          disabled={available.length === 0 || asking}
          onclick={() => (dropdownOpen = !dropdownOpen)}
          type="button"
        >
          <span style="background: {meta.dot}; box-shadow: 0 0 6px {meta.dot};" class="prov-dot"
          ></span>
          <span class="prov-name" title={providerText}>{providerText}</span>
          {#if available.length > 0}
            <svg
              class="caret"
              class:up={dropdownOpen}
              fill="none"
              height="14"
              stroke="currentColor"
              stroke-linecap="round"
              stroke-linejoin="round"
              stroke-width="2.2"
              viewBox="0 0 24 24"
              width="14"
            >
              <path d="M6 9l6 6 6-6" />
            </svg>
          {/if}
        </button>

        {#if dropdownOpen && available.length > 0}
          <div class="dropdown">
            <div class="dropdown-head">Available providers</div>
            {#each available as p (p)}
              <button class="prov-row" onclick={() => selectProvider(p)} type="button">
                <span style="background: {PROVIDERS[p].dot};" class="pdot"></span>
                <span class="pmeta">
                  <span class="pname">{PROVIDERS[p].label}</span>
                  <span class="pmodel">{modelLabel(p)}</span>
                </span>
                {#if p === provider}
                  <span class="pcheck">
                    <svg
                      fill="none"
                      height="15"
                      stroke="currentColor"
                      stroke-linecap="round"
                      stroke-linejoin="round"
                      stroke-width="2.2"
                      viewBox="0 0 24 24"
                      width="15"
                    >
                      <path d="M5 13l4 4L19 7" />
                    </svg>
                  </span>
                {/if}
              </button>
            {/each}
          </div>
        {/if}
      {:else}
        <!-- translation always goes to Gemini, whichever chat provider is picked -->
        <span class="provider-note">
          <span
            style="background: {PROVIDERS.gemini.dot}; box-shadow: 0 0 6px {PROVIDERS.gemini.dot};"
            class="prov-dot"
          ></span>
          Uses Gemini
        </span>
      {/if}
    </div>

    {#if tab === 'chat'}
      <!-- chat body -->
      <div class="body">
        <div bind:this={msglistEl} class="msglist" use:keepBottom>
          {#if chatNotice}
            <div class="chat-notice" role="alert">{chatNotice}</div>
          {/if}
          {#if available.length === 0}
            <div class="msg sage">
              <div class="bubble intro">
                No AI providers are available. Add a Gemini key in Settings, or install and sign in
                to the Claude or Codex CLI.
              </div>
            </div>
          {:else if messages.length === 0}
            <div class="msg sage">
              <div class="bubble intro">
                {#if game?.linked}
                  Linked to {game.name || game.exe}. Ask me anything, or tap a prompt below. Take a
                  screenshot with the image button, or press Ctrl+Shift+A to take one with a
                  question ready; you see it before anything is sent.
                {:else if game?.exe}
                  Nothing about this window is sent until you link it. Link {exeFile} above to ask about
                  it this session.
                {:else if game}
                  This window cannot be identified, so it cannot be linked and nothing about it is
                  sent.
                {:else}
                  Bring a game to the foreground and I'll link to it. Then ask me anything about
                  what's on screen.
                {/if}
              </div>
            </div>
            {#if game?.linked}
              <div class="chips">
                {#each SUGGESTIONS as s (s)}
                  <button class="chip" onclick={() => send({ text: s })} type="button">{s}</button>
                {/each}
              </div>
            {/if}
            <!-- last: a low panel opens scrolled to the end -->
            <p class="ai-note">{AI_NOTE}</p>
          {:else}
            {#each messages as m, i (i)}
              {#if m.role === 'user'}
                <div class="msg user">
                  {#if m.screenshot}
                    <span class="frame-chip">
                      {#if m.thumb}<canvas class="thumb" use:showBitmap={m.thumb}
                        ></canvas>{:else}<span class="thumb"></span>{/if}Screenshot
                    </span>
                  {/if}
                  <div class="bubble">{m.content}</div>
                </div>
              {:else}
                <div class="msg sage">
                  <div class="sage-col">
                    <div class="bubble">
                      <Markdown
                        complete={m.complete === true}
                        content={shownAnswer(m.content, m.search)}
                        onplain={() => {
                          m.plain = true;
                        }}
                        plain={m.plain === true}
                        streaming={m.streaming === true}
                      />
                      {#if m.streaming && !m.content}
                        <div class="thinking">Thinking…</div>
                      {:else if stoppedEmpty(m)}
                        <div class="stopped">Stopped.</div>
                      {/if}
                      {#if m.error}
                        <div
                          class="answer-error"
                          class:spaced={m.content.trim() !== ''}
                          role="alert"
                        >
                          [error] {m.error}
                        </div>
                      {/if}
                    </div>
                    {#if copyable(m) || (m.model && (m.content || !m.streaming))}
                      <div class="meta">
                        {m.model}{m.streaming ? ' · streaming' : ''}{m.search?.searched
                          ? ' · searched the web'
                          : ''}{#if copyable(m)}<button
                            class="copy-btn"
                            onclick={() => copyAnswer(m.content, i)}
                            type="button"
                          >
                            {copiedIndex === i ? 'Copied' : 'Copy'}
                          </button>{/if}
                      </div>
                    {/if}
                    {#if m.search}
                      <SearchSources report={m.search} />
                    {:else if m.searching && !m.streaming && !m.complete}
                      <div class="maybe-sent">{SEARCH_MAY_BE_SENT}</div>
                    {/if}
                  </div>
                </div>
              {/if}
            {/each}
            {#if hintChips}
              <div class="chips">
                <button
                  class="chip"
                  onclick={() => send({ text: ANOTHER_HINT_TURN })}
                  type="button"
                >
                  Another hint
                </button>
                <button class="chip" onclick={() => send({ text: FULL_ANSWER_TURN })} type="button">
                  Full answer
                </button>
              </div>
            {/if}
            {#if recap.line}
              <div class="chips recap">
                <span class="recap-when">Last answer {formatLastPlayed(recap.since)}</span>
                {#if recap.chip}
                  <button
                    class="chip"
                    onclick={() => send({ text: RECAP_QUESTION, recap: true })}
                    type="button"
                  >
                    {RECAP_QUESTION}
                  </button>
                {/if}
              </div>
            {/if}
          {/if}
        </div>

        <div class="inputbar">
          {#if chatShot.kind === 'fetched' || chatShot.kind === 'shown'}
            <div class="shot-preview">
              <div
                class="shot-frame"
                class:landed={chatShot.kind !== 'fetched'}
                aria-label="Screenshot of {shotName} that will be sent"
                role="img"
              >
                <canvas bind:this={chatCanvas} class="shot-canvas" use:showBitmap={chatBitmap}
                ></canvas>
              </div>
              <div class="shot-actions">
                <button
                  class="recapture"
                  disabled={!canTakeShot}
                  onclick={() => takeShot('chat')}
                  type="button"
                >
                  Retake
                </button>
                <button
                  class="recapture"
                  onclick={() => {
                    removeShot('chat');
                  }}
                  type="button"
                >
                  Remove
                </button>
              </div>
              <div class="shot-hint">To capture a new moment, hide Sage and open it again.</div>
            </div>
          {:else if chatShot.kind === 'failed'}
            <div class="shot-preview">
              <div class="shot-error" role="alert">
                The screenshot could not be taken: {chatShot.message}
              </div>
              <div class="shot-actions">
                <button
                  class="recapture"
                  disabled={!canTakeShot}
                  onclick={() => takeShot('chat')}
                  type="button"
                >
                  Retake
                </button>
              </div>
            </div>
          {/if}
          <div class="composer">
            <input
              bind:this={inputEl}
              class="text-input"
              disabled={!canSend}
              onkeydown={onKeydown}
              placeholder={askPlaceholder}
              bind:value={prompt}
            />
            <div class="inputrow">
              <button
                class="attach-btn"
                class:off={chatShot.kind !== 'shown'}
                aria-label="Take screenshot of {shotName}"
                disabled={!canTakeShot}
                onclick={() => takeShot('chat')}
                title="Take screenshot of {shotName}"
                type="button"
              >
                <svg
                  fill="none"
                  height="18"
                  stroke="currentColor"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  stroke-width="1.7"
                  viewBox="0 0 24 24"
                  width="18"
                >
                  <rect height="18" rx="2" width="18" x="3" y="3" /><circle
                    cx="8.5"
                    cy="8.5"
                    r="1.5"
                  /><path d="M21 15l-5-5L5 21" />
                </svg>
              </button>
              <button
                class="attach-btn hints-btn"
                class:off={!hintsFirst}
                aria-label="Hints first"
                aria-pressed={hintsFirst}
                onclick={toggleHints}
                title="Hints first"
                type="button"
              >
                <svg
                  fill="none"
                  height="18"
                  stroke="currentColor"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  stroke-width="1.7"
                  viewBox="0 0 24 24"
                  width="18"
                >
                  <path
                    d="M9 18h6M10 21h4M12 3a6 6 0 0 0-3.6 10.8c.6.5 1 1.2 1.1 2V16h5v-.2c.1-.8.5-1.5 1.1-2A6 6 0 0 0 12 3z"
                  />
                </svg>
                Hints first
              </button>
              <!-- not `disabled` with a provider that cannot search: the keyboard has to reach the reason -->
              <button
                class="attach-btn hints-btn search-btn"
                class:off={!webSwitch.on}
                class:unable={!webSwitch.able}
                aria-describedby="search-tip"
                aria-disabled={!webSwitch.able}
                aria-label="Search"
                aria-pressed={webSwitch.on}
                onclick={toggleSearch}
                type="button"
              >
                <svg
                  fill="none"
                  height="18"
                  stroke="currentColor"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  stroke-width="1.7"
                  viewBox="0 0 24 24"
                  width="18"
                >
                  <circle cx="11" cy="11" r="7" /><path d="M20 20l-4-4" />
                </svg>
                Search
              </button>
              <div id="search-tip" class="search-tip" role="tooltip">{webSwitch.tip}</div>
              {#if asking}
                <button
                  class="send-btn"
                  aria-label="Stop"
                  onclick={stop}
                  title="Stop"
                  type="button"
                >
                  <svg fill="currentColor" height="13" viewBox="0 0 24 24" width="13">
                    <rect height="14" rx="2" width="14" x="5" y="5" />
                  </svg>
                </button>
              {:else}
                <button
                  class="send-btn"
                  aria-label="Send"
                  disabled={!canSend || !prompt.trim() || sendBlocked(chatShot)}
                  onclick={() => send()}
                  title="Send"
                  type="button"
                >
                  <svg fill="currentColor" height="17" viewBox="0 0 24 24" width="17">
                    <path d="M3 11l18-8-8 18-2-7-8-3z" />
                  </svg>
                </button>
              {/if}
            </div>
          </div>
          <div class="footer">
            {#if game?.linked && (asking || availability[provider])}
              <span>
                {asking
                  ? `${modelLabel(provider)} is answering`
                  : `Enter sends to ${modelLabel(provider)}`}
              </span>
            {/if}
            {#if saveStatus}<span title={SAVE_STATUS_TOOLTIP}>{saveStatus}</span>{/if}
          </div>
        </div>
      </div>
    {:else}
      <!-- translate -->
      <div class="body translate">
        <div class="lang-row">
          <span>Auto-detect</span>
          <svg
            aria-hidden="true"
            fill="none"
            height="10"
            stroke="currentColor"
            stroke-linecap="round"
            stroke-linejoin="round"
            stroke-width="1.4"
            viewBox="0 0 14 10"
            width="14"
          >
            <path d="M1 5h12M9.5 1.5 13 5 9.5 8.5" />
          </svg>
          <span class="lang-to">English</span>
        </div>
        <div class="translate-result">
          {#if translateBusy}
            <div class="thinking">Translating…</div>
          {:else if translateText || translateError}
            {#if translateText}
              <div class="translate-text">{translateText}</div>
            {/if}
            {#if translateError}
              <div class="te-title failed" role="alert">{translateError}</div>
            {/if}
          {:else if !availability.gemini}
            <div class="translate-empty">
              <div class="te-title">Translation needs a Gemini key.</div>
              <div class="te-sub">Add a Gemini key in Settings.</div>
            </div>
          {:else if !translatePreview(translateShot)}
            <div class="translate-empty">
              <div class="te-title">No foreign text captured yet.</div>
              <div class="te-sub">
                Ctrl+Shift+T takes a screenshot of the linked game and shows it here; press Enter or
                Translate to send it.
              </div>
            </div>
          {/if}
        </div>
        {#if translatePreview(translateShot)}
          <div class="shot-preview wide">
            <div
              class="shot-frame"
              class:landed={translateShot.kind !== 'fetched'}
              aria-label="Screenshot of {shotName} that will be sent"
              role="img"
            >
              <canvas
                bind:this={translateCanvas}
                class="shot-canvas"
                use:showBitmap={translateBitmap}
              ></canvas>
            </div>
            <div class="shot-actions">
              <button
                class="recapture"
                disabled={!canRetakeTranslate}
                onclick={() => takeShot('translate')}
                type="button"
              >
                Retake
              </button>
              <button
                class="recapture"
                disabled={translateBusy}
                onclick={() => {
                  removeShot('translate');
                }}
                type="button"
              >
                Remove
              </button>
            </div>
            <div class="shot-hint">To capture a new moment, hide Sage and open it again.</div>
          </div>
        {:else if translateShot.kind === 'failed'}
          <div class="shot-preview wide">
            <div class="shot-error" role="alert">
              The screenshot could not be taken: {translateShot.message}
            </div>
            <div class="shot-actions">
              <button
                class="recapture"
                disabled={!canRetakeTranslate}
                onclick={() => takeShot('translate')}
                type="button"
              >
                Retake
              </button>
            </div>
          </div>
        {/if}
        <div class="translate-actions">
          <button
            bind:this={translateBtn}
            class="recapture go"
            disabled={!canTranslate}
            onclick={runTranslate}
            type="button"
          >
            {sendableShot(translateShot) === null ? 'Take screenshot' : 'Translate'}
          </button>
          <button
            class="recapture"
            disabled={!translateText}
            onclick={copyTranslation}
            type="button"
          >
            Copy
          </button>
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  /* Where the light around a thinking panel stands. */
  @property --turn {
    syntax: '<angle>';
    inherits: false;
    initial-value: 0deg;
  }

  * {
    box-sizing: border-box;
  }
  .overlay-root {
    width: 100vw;
    height: 100vh;
    padding: 14px;
    display: flex;
    font-family: var(--font-body);
    color: var(--color-t-hi);
    background: transparent;
  }
  /* The window is transparent: a backdrop blur would have nothing to blur, so
     the surface itself is opaque enough to read over a bright scene. */
  .panel {
    position: relative;
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border-radius: 16px;
    background: color-mix(in srgb, var(--color-ink-1) 95%, transparent);
    box-shadow:
      0 0 0 1px color-mix(in oklab, var(--accent) 30%, transparent),
      0 4px 14px rgba(0, 0, 0, 0.5);
  }
  /* A ring of light, masked down to the panel's edge; it turns only while Sage thinks. */
  .panel::before {
    content: '';
    position: absolute;
    inset: -2px;
    padding: 3px;
    border-radius: 18px;
    pointer-events: none;
    background: conic-gradient(
      from var(--turn),
      transparent 55%,
      var(--accent) 82%,
      color-mix(in oklab, var(--accent) 35%, white) 97%,
      transparent
    );
    mask:
      linear-gradient(#000 0 0) content-box exclude,
      linear-gradient(#000 0 0);
    opacity: 0;
    transition: opacity 0.4s ease;
  }
  .panel.busy::before {
    opacity: 1;
    animation: run-around 1.8s linear infinite;
  }
  @keyframes run-around {
    to {
      --turn: 360deg;
    }
  }

  /* title bar */
  .titlebar {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 12px 12px 10px 18px;
    cursor: move;
    user-select: none;
  }
  .wordmark {
    font: 700 19px var(--font-display);
  }
  .ai-tag {
    margin-left: -6px;
    padding: 3px 7px;
    border: 1px solid var(--color-line);
    border-radius: 6px;
    font: 600 12px var(--font-body);
    color: var(--color-t-mid);
    background: none;
    cursor: help;
  }
  /* Under the title bar and over the rest, so that it takes no room from the chat. */
  .ai-tip {
    position: absolute;
    top: 52px;
    right: 12px;
    left: 12px;
    z-index: 6;
    padding: 10px 12px;
    border-radius: 10px;
    font-size: 13px;
    line-height: 1.45;
    color: var(--color-t-hi);
    background: var(--color-ink-3);
    box-shadow:
      inset 0 0 0 1px var(--color-line),
      0 8px 24px rgba(0, 0, 0, 0.5);
    visibility: hidden;
    pointer-events: none;
  }
  .ai-tag:hover + .ai-tip,
  .ai-tag:focus + .ai-tip {
    visibility: visible;
  }
  .title-actions {
    margin-left: auto;
    display: flex;
    gap: 2px;
  }
  .icon-btn {
    width: 36px;
    height: 36px;
    display: grid;
    place-items: center;
    border: 0;
    border-radius: 9px;
    background: transparent;
    color: var(--color-t-mid);
    cursor: pointer;
    transition:
      background 0.2s ease,
      color 0.2s ease;
  }
  .icon-btn:hover {
    color: var(--color-t-hi);
    background: rgba(255, 255, 255, 0.1);
  }
  .icon-btn svg {
    transition: transform 0.45s var(--ease-land);
  }
  .icon-btn.renew:hover svg {
    transform: rotate(-90deg);
  }
  .icon-btn.hide:hover svg {
    transform: translateY(2px);
  }

  /* the game */
  .gamebar {
    display: flex;
    align-items: center;
    gap: 12px;
    margin: 0 14px 12px;
    padding: 9px 12px 9px 9px;
    border-radius: 13px;
    background: linear-gradient(
      90deg,
      color-mix(in oklab, var(--accent) 24%, var(--color-ink-2)),
      transparent
    );
  }
  .game-tile {
    flex-shrink: 0;
    width: 42px;
    height: 42px;
    display: grid;
    place-items: center;
    border-radius: 9px;
    font: 700 20px var(--font-display);
    text-transform: uppercase;
    background: linear-gradient(
      150deg,
      color-mix(in oklab, var(--accent) 85%, black),
      color-mix(in oklab, var(--accent) 30%, black)
    );
  }
  .game-tile.muted {
    background: var(--color-ink-3);
  }
  .game-meta {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .game-title,
  .game-exe {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .game-title {
    font: 700 17px / 1.25 var(--font-display);
  }
  .game-title.dim {
    color: var(--color-t-mid);
  }
  .game-exe {
    font-size: 12.5px;
    color: var(--color-t-mid);
  }
  .linked {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 7px;
    font-size: 13.5px;
    font-weight: 600;
    color: var(--color-ok);
  }
  .linked::before {
    content: '';
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: currentColor;
  }
  .link-btn {
    flex-shrink: 0;
    height: 44px;
    margin: 0 14px 12px;
    padding: 0 16px;
    border: 0;
    border-radius: 12px;
    font-size: 14.5px;
    font-weight: 700;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--color-on-accent);
    background: var(--accent);
    cursor: pointer;
    transition: background 0.2s ease;
  }
  .link-btn:hover {
    background: color-mix(in oklab, var(--accent) 88%, white);
  }

  /* tabs + provider */
  .tabrow {
    position: relative;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 0 14px 12px;
  }
  .tabs {
    position: relative;
    flex-shrink: 0;
    display: grid;
    grid-template-columns: 1fr 1fr;
    padding: 3px;
    border-radius: 12px;
    background: var(--color-ink-0);
  }
  .tab-thumb {
    position: absolute;
    inset: 3px 50% 3px 3px;
    border-radius: 9px;
    background: color-mix(in oklab, var(--accent) 26%, var(--color-ink-2));
    transition: transform 0.4s var(--ease-land);
  }
  .tab-thumb.right {
    transform: translateX(100%);
  }
  .tab {
    position: relative;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    height: 34px;
    padding: 0 10px;
    border: 0;
    border-radius: 9px;
    font-size: 14px;
    font-weight: 600;
    color: var(--color-t-mid);
    background: transparent;
    cursor: pointer;
    transition: color 0.2s ease;
  }
  .tab:hover,
  .tab.active {
    color: var(--color-t-hi);
  }
  .provider-pill,
  .provider-note {
    min-width: 0;
    min-height: 40px;
    display: inline-flex;
    align-items: center;
    gap: 8px;
    border-radius: 10px;
    line-height: 1.2;
    text-align: left;
  }
  .provider-pill {
    padding: 0 6px 0 8px;
    border: 0;
    font-size: 14px;
    font-weight: 600;
    color: var(--color-t-hi);
    background: transparent;
    cursor: pointer;
    transition: background 0.2s ease;
  }
  .provider-pill:hover:enabled {
    background: rgba(255, 255, 255, 0.1);
  }
  .provider-pill:disabled {
    cursor: default;
    opacity: 0.6;
  }
  .provider-note {
    padding-right: 4px;
    font-size: 13px;
    font-weight: 500;
    color: var(--color-t-mid);
  }
  .prov-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .prov-dot {
    flex-shrink: 0;
    width: 8px;
    height: 8px;
    border-radius: 50%;
  }
  .caret {
    flex-shrink: 0;
    color: var(--color-t-mid);
    transition: transform 0.3s var(--ease-land);
  }
  .caret.up {
    transform: rotate(180deg);
  }

  /* provider dropdown */
  .dropdown {
    position: absolute;
    top: 46px;
    right: 14px;
    z-index: 20;
    width: 250px;
    padding: 6px;
    border-radius: 13px;
    background: var(--color-ink-3);
    box-shadow: 0 16px 40px rgba(0, 0, 0, 0.6);
    max-height: calc(100vh - 266px);
    overflow-y: auto;
    transform-origin: 85% 0;
    animation: drop-open 0.28s var(--ease-land);
  }
  @keyframes drop-open {
    from {
      opacity: 0;
      transform: scale(0.92) translateY(-6px);
    }
  }
  .dropdown-head {
    padding: 7px 10px;
    font-size: 13px;
    color: var(--color-t-mid);
  }
  .prov-row {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 9px 10px;
    border: 0;
    border-radius: 9px;
    text-align: left;
    background: transparent;
    cursor: pointer;
  }
  .prov-row:hover {
    background: rgba(255, 255, 255, 0.08);
  }
  .pdot {
    flex-shrink: 0;
    width: 9px;
    height: 9px;
    border-radius: 50%;
  }
  .pmeta {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .pname {
    font-size: 14.5px;
    font-weight: 600;
    color: var(--color-t-hi);
  }
  .pmodel {
    font-size: 12.5px;
    color: var(--color-t-mid);
    overflow-wrap: anywhere;
  }
  .pcheck {
    margin-left: auto;
    color: var(--color-accent-text);
  }

  /* chat body */
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .msglist {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 10px 18px 16px;
    display: flex;
    flex-direction: column;
    gap: 20px;
  }
  .msg {
    max-width: 100%;
    display: flex;
    animation: rise-in 0.42s var(--ease-land);
  }
  .bubble {
    font-size: 15px;
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  /* The intro text wraps in the template; pre-wrap would render those breaks. */
  .bubble.intro {
    white-space: normal;
    color: var(--color-t-mid);
  }
  .ai-note {
    margin: 0;
    font-size: 14px;
    color: var(--color-t-mid);
  }
  /* A question flies up from the composer. */
  .msg.user {
    flex-direction: column;
    align-items: flex-end;
    transform-origin: 100% 100%;
    animation-name: fly-up;
  }
  @keyframes fly-up {
    from {
      opacity: 0;
      transform: translateY(26px) scale(0.92);
    }
  }
  .msg.user .bubble {
    max-width: 88%;
    padding: 9px 14px;
    border-radius: 14px 14px 4px 14px;
    background: color-mix(in oklab, var(--accent) 30%, var(--color-ink-2));
  }
  /* A wide code block or table scrolls inside the answer, never widens the panel. */
  .sage-col {
    min-width: 0;
  }
  /* The answer sets its own wrapping; the template's line breaks around it must not render. */
  .sage-col .bubble {
    white-space: normal;
  }
  .meta {
    margin-top: 6px;
    font-size: 12.5px;
    color: var(--color-t-lo);
  }
  .maybe-sent {
    margin-top: 8px;
    font-size: 13px;
    color: var(--color-t-mid);
  }
  .copy-btn {
    margin-left: 6px;
    padding: 4px 6px;
    border: 0;
    border-radius: 6px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--color-t-mid);
    background: none;
    cursor: pointer;
  }
  .copy-btn:hover {
    color: var(--color-t-hi);
    background: rgba(255, 255, 255, 0.1);
  }
  .answer-error,
  .chat-notice,
  .shot-error {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: var(--color-err);
  }
  .answer-error.spaced {
    margin-top: 8px;
  }
  .chat-notice,
  .shot-error {
    font-size: 14px;
  }
  .frame-chip {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
    font-size: 12.5px;
    color: var(--color-t-mid);
  }
  .frame-chip .thumb {
    width: 36px;
    height: 24px;
    border-radius: 4px;
    background: color-mix(in oklab, var(--accent) 40%, var(--color-ink-2));
  }
  .frame-chip canvas.thumb {
    object-fit: contain;
  }
  /* A band of light crosses the word, until the first of the answer is there. */
  .stopped {
    color: var(--color-t-lo);
  }
  .thinking {
    width: fit-content;
    font-size: 15px;
    font-weight: 600;
    color: transparent;
    background: linear-gradient(
        100deg,
        var(--color-t-lo) 35%,
        color-mix(in oklab, var(--accent) 50%, white) 50%,
        var(--color-t-lo) 65%
      )
      0 0 / 250% 100%;
    background-clip: text;
    animation: gleam 1.5s linear infinite;
  }
  @keyframes gleam {
    from {
      background-position: 125% 0;
    }
    to {
      background-position: -25% 0;
    }
  }

  /* a screenshot, shown before it is sent */
  .shot-preview {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 8px;
    margin-bottom: 12px;
    animation: rise-in 0.42s var(--ease-land);
  }
  .shot-frame {
    position: relative;
    max-width: 100%;
    border-radius: 9px;
    overflow: hidden;
  }
  /* It lands with the flash of a shutter: a white sheet that fades, which costs
     the graphics card less than a filter over the picture. */
  .shot-frame.landed::after {
    content: '';
    position: absolute;
    inset: 0;
    background: white;
    opacity: 0;
    animation: flash 0.55s ease-out;
  }
  @keyframes flash {
    from {
      opacity: 0.85;
    }
  }
  .shot-canvas {
    display: block;
    width: auto;
    height: auto;
    max-width: 100%;
    max-height: 30vh;
  }
  .shot-actions {
    display: flex;
    gap: 8px;
  }
  /* the translate screenshot spans the panel above its actions */
  .shot-preview.wide {
    align-items: stretch;
    margin-bottom: 0;
  }
  .shot-preview.wide .shot-canvas {
    width: 100%;
    object-fit: contain;
  }
  .shot-hint {
    font-size: 13px;
    color: var(--color-t-lo);
  }

  /* suggested prompt chips */
  .chips {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .chip {
    min-height: 38px;
    padding: 6px 14px;
    border: 0;
    border-radius: 10px;
    font-size: 14px;
    font-weight: 600;
    text-align: left;
    color: var(--color-t-hi);
    background: color-mix(in oklab, var(--accent) 13%, var(--color-ink-2));
    cursor: pointer;
    animation: rise-in 0.42s var(--ease-land) backwards;
    transition:
      background 0.2s ease,
      transform 0.3s var(--ease-land);
  }
  .chip:nth-child(2) {
    animation-delay: 60ms;
  }
  .chip:nth-child(3) {
    animation-delay: 120ms;
  }
  .chip:hover {
    background: color-mix(in oklab, var(--accent) 30%, var(--color-ink-2));
    transform: translateY(-1px);
  }
  .recap-when {
    font-size: 13px;
    color: var(--color-t-lo);
  }

  /* composer: the question on its own line, and under it what goes with it */
  .inputbar {
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding: 0 14px 10px;
  }
  .composer {
    position: relative;
    flex-shrink: 0;
    border-radius: 14px;
    background: var(--color-ink-2);
    box-shadow: inset 0 0 0 1px var(--color-line);
    transition: box-shadow 0.25s ease;
  }
  /* The whole composer is the field's focus ring. */
  .composer:has(.text-input:focus) {
    box-shadow: inset 0 0 0 2px color-mix(in oklab, var(--accent) 75%, transparent);
  }
  .text-input {
    display: block;
    width: 100%;
    height: 46px;
    padding: 4px 16px 0;
    border: 0;
    outline: none;
    font-size: 15px;
    color: var(--color-t-hi);
    background: transparent;
    text-overflow: ellipsis;
  }
  .text-input::placeholder {
    color: var(--color-t-lo);
  }
  .inputrow {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px 6px;
  }
  .attach-btn {
    flex-shrink: 0;
    min-width: 38px;
    height: 38px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    border: 0;
    border-radius: 9px;
    font-size: 13.5px;
    font-weight: 600;
    color: var(--color-accent-text);
    background: color-mix(in oklab, var(--accent) 22%, transparent);
    cursor: pointer;
    transition:
      background 0.2s ease,
      color 0.2s ease;
  }
  .hints-btn {
    padding: 0 12px 0 9px;
  }
  .attach-btn.off {
    color: var(--color-t-mid);
    background: transparent;
  }
  .attach-btn:hover:enabled {
    color: var(--color-t-hi);
    background: color-mix(in oklab, var(--accent) 30%, transparent);
  }
  .attach-btn:disabled {
    cursor: default;
    opacity: 0.4;
  }
  .attach-btn.unable {
    color: var(--color-t-lo);
    background: transparent;
    cursor: default;
  }
  /* Over the chat, above the composer: a `title` would not show to the keyboard. */
  .search-tip {
    position: absolute;
    right: 0;
    bottom: calc(100% + 6px);
    left: 0;
    z-index: 5;
    padding: 10px 12px;
    border-radius: 10px;
    font-size: 13px;
    line-height: 1.45;
    color: var(--color-t-hi);
    background: var(--color-ink-3);
    box-shadow:
      inset 0 0 0 1px var(--color-line),
      0 8px 24px rgba(0, 0, 0, 0.5);
    visibility: hidden;
    pointer-events: none;
  }
  /* The mouse may just pass over the switch on its way elsewhere. */
  .search-btn:hover + .search-tip {
    visibility: visible;
    transition: visibility 0s 0.35s;
  }
  .search-btn:focus-visible + .search-tip {
    visibility: visible;
    transition: none;
  }
  .send-btn {
    flex-shrink: 0;
    width: 44px;
    height: 38px;
    margin-left: auto;
    display: grid;
    place-items: center;
    border: 0;
    border-radius: 9px;
    color: var(--color-on-accent);
    background: var(--accent);
    cursor: pointer;
    transition:
      transform 0.3s var(--ease-land),
      background 0.25s ease,
      color 0.25s ease;
  }
  .send-btn:hover:enabled {
    transform: scale(1.06);
  }
  .send-btn:active:enabled {
    transform: scale(0.92);
    transition-duration: 0.08s;
  }
  .send-btn:disabled {
    color: var(--color-t-lo);
    background: rgba(255, 255, 255, 0.08);
    cursor: default;
  }
  .footer {
    flex-shrink: 0;
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 2px 10px;
    padding: 8px 4px 0;
    font-size: 12.5px;
    color: var(--color-t-lo);
    overflow-wrap: anywhere;
  }

  /* translate view */
  .translate {
    padding: 6px 18px 16px;
    gap: 14px;
  }
  .lang-row {
    display: flex;
    align-items: center;
    gap: 9px;
    font-size: 14px;
    color: var(--color-t-lo);
  }
  .lang-to {
    font-weight: 600;
    color: var(--color-t-hi);
  }
  .translate-result {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
  }
  .translate-text {
    font-size: 17px;
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    animation: rise-in 0.42s var(--ease-land);
  }
  .translate-empty {
    margin: auto 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .te-title {
    font-size: 15px;
    font-weight: 600;
  }
  .te-title.failed {
    color: var(--color-err);
  }
  .te-sub {
    font-size: 14px;
    line-height: 1.5;
    color: var(--color-t-mid);
  }
  .translate-actions {
    display: flex;
    gap: 8px;
  }
  .recapture {
    height: 38px;
    padding: 0 14px;
    border: 0;
    border-radius: 10px;
    font-size: 14px;
    font-weight: 600;
    color: var(--color-t-hi);
    background: rgba(255, 255, 255, 0.1);
    cursor: pointer;
    transition: background 0.2s ease;
  }
  .recapture:hover:enabled {
    background: rgba(255, 255, 255, 0.18);
  }
  .recapture:disabled {
    cursor: default;
    opacity: 0.45;
  }
  .translate-actions .recapture {
    height: 46px;
  }
  .translate-actions .go {
    flex: 1;
    font-weight: 700;
    color: var(--color-on-accent);
    background: var(--accent);
  }
  .translate-actions .go:hover:enabled {
    background: color-mix(in oklab, var(--accent) 88%, white);
  }

  /* In a low window the picture gives way first: small, its buttons beside it, scrolling at worst.
     The question field and the footer never leave the panel. */
  @media (max-height: 720px) {
    .shot-preview,
    .shot-preview.wide {
      min-height: 0;
      overflow-y: auto;
      flex-flow: row wrap;
      align-items: center;
      align-content: start;
      gap: 8px 12px;
    }
    .shot-preview .shot-canvas,
    .shot-preview.wide .shot-canvas {
      width: auto;
      max-width: calc(100vw - 160px);
      max-height: 96px;
    }
    .shot-actions {
      flex-direction: column;
    }
    .shot-hint,
    .shot-error {
      flex-basis: 100%;
    }
    .translate-result {
      min-height: 52px;
    }
  }
  @media (max-height: 520px) {
    .overlay-root {
      padding: 6px;
    }
    .titlebar {
      padding: 4px 8px 4px 14px;
    }
    .ai-tip {
      top: 42px;
    }
    .gamebar {
      margin: 0 10px 6px;
      padding: 3px 10px 3px 4px;
    }
    .game-tile {
      width: 36px;
      height: 36px;
      font-size: 17px;
    }
    .link-btn {
      height: 36px;
      margin: 0 10px 6px;
    }
    .tabrow {
      padding: 0 10px 6px;
    }
    .tab {
      height: 30px;
    }
    .provider-pill,
    .provider-note {
      min-height: 36px;
    }
    .dropdown {
      top: 40px;
      right: 10px;
      max-height: calc(100vh - 152px);
    }
    .link-btn ~ .tabrow .dropdown {
      max-height: calc(100vh - 194px);
    }
    .dropdown-head {
      padding: 4px 10px;
    }
    .prov-row {
      padding: 6px 10px;
    }
    .msglist {
      padding: 6px 14px 8px;
      gap: 12px;
    }
    .shot-preview {
      margin-bottom: 8px;
    }
    .shot-preview .shot-canvas,
    .shot-preview.wide .shot-canvas {
      max-width: calc(100vw - 214px);
      max-height: 64px;
    }
    .shot-actions {
      flex-direction: row;
    }
    .inputbar {
      padding: 0 10px 6px;
    }
    .text-input {
      height: 40px;
    }
    .inputrow {
      padding: 0 5px 5px;
    }
    .footer {
      padding-top: 4px;
    }
    .translate {
      padding: 2px 14px 10px;
      gap: 8px;
    }
    .translate-actions .recapture {
      height: 38px;
    }
  }
  /* The narrowest window has room for the words of the tabs and switches or their pictures, not
     for both. */
  @media (max-width: 360px) {
    .tab svg,
    .hints-btn svg {
      display: none;
    }
    .hints-btn {
      padding: 0 8px;
    }
  }
</style>
