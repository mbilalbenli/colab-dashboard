import type { ChatMessageRecord, ChatThread } from '../types/api';
import {
  buildAuthHeaders,
  createChat,
  deleteChat,
  isTauriEnv,
  listChats,
  renameChat,
  saveChat,
} from '../api/tauri';

export interface ChatStoreSnapshot {
  threads: ChatThread[];
  activeThreadId: string | null;
  streamingIds: string[];
  initialized: boolean;
}

type Listener = () => void;

const MAX_HISTORY_IMAGE_TURNS = 2;
let nextMessageSeq = 0;

export function splitThinkingText(
  rawContent: string,
  explicitReasoning = ''
): { content: string; reasoning: string | null } {
  const parts: string[] = [];
  if (explicitReasoning.trim()) parts.push(explicitReasoning.trim());
  let remaining = rawContent;

  const firstClose = remaining.indexOf('</think>');
  const firstOpen = remaining.indexOf('<think>');
  if (firstClose !== -1 && (firstOpen === -1 || firstClose < firstOpen)) {
    const thought = remaining.slice(0, firstClose).trim();
    if (thought) parts.push(thought);
    remaining = remaining.slice(firstClose + 8).replace(/^[\r\n ]+/, '');
  }

  while (true) {
    const oIdx = remaining.indexOf('<think>');
    if (oIdx === -1) break;
    const cIdx = remaining.indexOf('</think>', oIdx + 7);
    if (cIdx === -1) {
      const thought = remaining.slice(oIdx + 7).trim();
      if (thought) parts.push(thought);
      remaining = remaining.slice(0, oIdx);
      break;
    }
    const thought = remaining.slice(oIdx + 7, cIdx).trim();
    if (thought) parts.push(thought);
    remaining = (remaining.slice(0, oIdx) + remaining.slice(cIdx + 8)).replace(/^[\r\n ]+/, '');
  }

  const reasoning = parts.length > 0 ? parts.join('\n\n') : null;
  return { content: remaining, reasoning };
}

export function buildApiMessages(
  thread: Pick<ChatThread, 'system_prompt' | 'messages'>,
  supportsVision = true
): Array<Record<string, unknown>> {
  const apiMessages: Array<Record<string, unknown>> = [];
  const sysPrompt = thread.system_prompt.trim();
  if (sysPrompt) {
    apiMessages.push({ role: 'system', content: sysPrompt });
  }

  const cleanMessages = thread.messages.filter((m) => {
    if (m.error != null) return false;
    const hasText = m.content.trim().length > 0;
    const hasImages = m.images.length > 0;
    if (m.role === 'assistant' && !hasText && !hasImages) return false;
    if (m.role === 'user' && !hasText && !hasImages) return false;
    return true;
  });

  const imageTurnIndices = new Set<number>();
  if (supportsVision) {
    const userImageIndices: number[] = [];
    cleanMessages.forEach((m, idx) => {
      if (m.role === 'user' && m.images.length > 0) {
        userImageIndices.push(idx);
      }
    });
    for (const idx of userImageIndices.slice(-MAX_HISTORY_IMAGE_TURNS)) {
      imageTurnIndices.add(idx);
    }
  }

  interface CoalescedTurn {
    role: 'user' | 'assistant' | 'system';
    texts: string[];
    images: string[];
  }

  const coalesced: CoalescedTurn[] = [];
  cleanMessages.forEach((m, idx) => {
    const keepImages =
      m.role === 'user' && m.images.length > 0 && imageTurnIndices.has(idx);
    const imagesForTurn = keepImages ? m.images : [];
    let textForTurn = m.content;
    if (m.images.length > 0 && !keepImages && !textForTurn.trim()) {
      textForTurn = '[image]';
    }
    if (!textForTurn.trim() && imagesForTurn.length === 0) {
      return;
    }

    const prev = coalesced[coalesced.length - 1];
    if (prev && prev.role === m.role) {
      if (textForTurn.trim()) prev.texts.push(textForTurn);
      if (imagesForTurn.length > 0) prev.images.push(...imagesForTurn);
    } else {
      coalesced.push({
        role: m.role,
        texts: textForTurn.trim() ? [textForTurn] : [],
        images: [...imagesForTurn],
      });
    }
  });

  for (const turn of coalesced) {
    const combinedText = turn.texts.join('\n\n');
    if (turn.role === 'user' && turn.images.length > 0) {
      apiMessages.push({
        role: 'user',
        content: [
          ...(combinedText ? [{ type: 'text', text: combinedText }] : []),
          ...turn.images.map((url) => ({
            type: 'image_url',
            image_url: { url },
          })),
        ],
      });
    } else {
      apiMessages.push({
        role: turn.role,
        content: combinedText,
      });
    }
  }

  return apiMessages;
}

class ChatManager {
  private threads: ChatThread[] = [];
  private activeThreadId: string | null = null;
  private streamingIds = new Set<string>();
  private controllers = new Map<string, AbortController>();
  /** Threads deleted locally; in-flight streams must not persist (and thereby resurrect) them. */
  private deletedIds = new Set<string>();
  private initialized = false;
  private initPromise: Promise<void> | null = null;
  private listeners = new Set<Listener>();
  private snapshot: ChatStoreSnapshot = {
    threads: [],
    activeThreadId: null,
    streamingIds: [],
    initialized: false,
  };

  subscribe = (listener: Listener): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (): ChatStoreSnapshot => this.snapshot;

  private emit() {
    this.snapshot = {
      threads: [...this.threads],
      activeThreadId: this.activeThreadId,
      streamingIds: Array.from(this.streamingIds),
      initialized: this.initialized,
    };
    for (const l of this.listeners) l();
  }

  async ensureInitialized(defaultModelId: string, untitledLabel: string): Promise<void> {
    if (this.initialized) return;
    if (this.initPromise) return this.initPromise;

    this.initPromise = (async () => {
      try {
        const loaded = await listChats();
        if (loaded.length > 0) {
          this.threads = loaded;
          this.activeThreadId = loaded[0].id;
        } else {
          const created = await createChat({
            title: untitledLabel,
            modelId: defaultModelId,
            systemPrompt: '',
          });
          this.threads = [created];
          this.activeThreadId = created.id;
        }
      } catch {
        const now = new Date().toISOString();
        const fallback: ChatThread = {
          id: `local-${Date.now().toString(36)}-${++nextMessageSeq}`,
          title: untitledLabel,
          model_id: defaultModelId,
          system_prompt: '',
          temperature: null,
          max_tokens: null,
          created_at: now,
          updated_at: now,
          messages: [],
        };
        this.threads = [fallback];
        this.activeThreadId = fallback.id;
      } finally {
        this.initialized = true;
        this.emit();
      }
    })();

    return this.initPromise;
  }

  setActiveThread(threadId: string) {
    if (this.threads.some((t) => t.id === threadId)) {
      this.activeThreadId = threadId;
      this.emit();
    }
  }

  async createNewThread(defaultModelId: string, untitledLabel: string): Promise<ChatThread> {
    const created = await createChat({
      title: untitledLabel,
      modelId: defaultModelId,
      systemPrompt: '',
    });
    this.threads = [created, ...this.threads.filter((t) => t.id !== created.id)];
    this.activeThreadId = created.id;
    this.emit();
    return created;
  }

  async renameThread(threadId: string, newTitle: string): Promise<void> {
    const trimmed = newTitle.trim();
    if (!trimmed) return;
    const updated = await renameChat(threadId, trimmed);
    this.threads = this.threads.map((t) => (t.id === threadId ? updated : t));
    this.emit();
  }

  async deleteThread(
    threadId: string,
    defaultModelId: string,
    untitledLabel: string
  ): Promise<void> {
    this.deletedIds.add(threadId);
    this.abortStream(threadId);
    let remaining: ChatThread[];
    try {
      remaining = await deleteChat(threadId);
    } catch (err) {
      this.deletedIds.delete(threadId);
      throw err;
    }
    if (remaining.length > 0) {
      this.threads = remaining;
      if (this.activeThreadId === threadId) {
        this.activeThreadId = remaining[0].id;
      }
    } else {
      const created = await createChat({
        title: untitledLabel,
        modelId: defaultModelId,
        systemPrompt: '',
      });
      this.threads = [created];
      this.activeThreadId = created.id;
    }
    this.emit();
  }

  async updateThreadMeta(
    threadId: string,
    patch: {
      model_id?: string | null;
      system_prompt?: string;
      temperature?: number | null;
      max_tokens?: number | null;
    }
  ): Promise<void> {
    const target = this.threads.find((t) => t.id === threadId);
    if (!target) return;
    const next: ChatThread = {
      ...target,
      ...patch,
      updated_at: new Date().toISOString(),
    };
    this.threads = this.threads.map((t) => (t.id === threadId ? next : t));
    this.emit();
    try {
      await saveChat(next);
    } catch {
      // keep optimistic update
    }
  }

  async clearThreadMessages(threadId: string): Promise<void> {
    this.abortStream(threadId);
    const target = this.threads.find((t) => t.id === threadId);
    if (!target) return;
    const next: ChatThread = {
      ...target,
      messages: [],
      updated_at: new Date().toISOString(),
    };
    this.threads = this.threads.map((t) => (t.id === threadId ? next : t));
    this.emit();
    try {
      await saveChat(next);
    } catch {
      // ignore
    }
  }

  abortStream(threadId: string) {
    const ctrl = this.controllers.get(threadId);
    if (ctrl) {
      ctrl.abort();
      this.controllers.delete(threadId);
    }
    if (this.streamingIds.delete(threadId)) {
      this.emit();
    }
  }

  async sendMessage(opts: {
    threadId: string;
    text: string;
    imageDataUrl?: string | null;
    apiBaseUrl: string;
    apiKey?: string | null;
    fallbackModelId: string;
    supportsVision?: boolean;
    /** Localized text stored on a response the user stopped. */
    stoppedText?: string;
    /** Converts a raw failure into localized, sanitized user-facing text. */
    formatError?: (err: unknown) => string;
  }): Promise<void> {
    const {
      threadId,
      text,
      imageDataUrl,
      apiBaseUrl,
      apiKey,
      fallbackModelId,
      supportsVision = true,
      stoppedText = 'Stream aborted by user',
      formatError = (err: unknown) => (err instanceof Error ? err.message : String(err)),
    } = opts;
    const trimmed = text.trim();
    if ((!trimmed && !imageDataUrl) || this.streamingIds.has(threadId)) return;

    const current = this.threads.find((t) => t.id === threadId);
    if (!current) return;

    const now = new Date().toISOString();
    const userMsg: ChatMessageRecord = {
      id: `msg-${Date.now().toString(36)}-${++nextMessageSeq}-u`,
      role: 'user',
      content: trimmed,
      images: imageDataUrl ? [imageDataUrl] : [],
      timestamp: now,
      error: null,
    };

    const assistantId = `msg-${Date.now().toString(36)}-${++nextMessageSeq}-a`;
    const assistantMsg: ChatMessageRecord = {
      id: assistantId,
      role: 'assistant',
      content: '',
      images: [],
      timestamp: now,
      error: null,
    };

    // Auto-title thread from first user prompt if still generic
    const shouldAutoTitle = current.messages.length === 0 && trimmed.length > 0;
    const nextTitle = shouldAutoTitle
      ? trimmed.slice(0, 40) + (trimmed.length > 40 ? '...' : '')
      : current.title;

    const modelId = current.model_id || fallbackModelId;
    const historyForApi = [...current.messages, userMsg];
    const updatedThread: ChatThread = {
      ...current,
      title: nextTitle,
      model_id: modelId,
      updated_at: now,
      messages: [...historyForApi, assistantMsg],
    };

    this.threads = [
      updatedThread,
      ...this.threads.filter((t) => t.id !== threadId),
    ];
    this.streamingIds.add(threadId);
    const controller = new AbortController();
    this.controllers.set(threadId, controller);
    this.emit();

    const updateAssistant = (
      content: string,
      error: string | null = null,
      reasoning: string | null = null
    ) => {
      this.threads = this.threads.map((t) => {
        if (t.id !== threadId) return t;
        return {
          ...t,
          updated_at: new Date().toISOString(),
          messages: t.messages.map((m) =>
            m.id === assistantId ? { ...m, content, reasoning, error } : m
          ),
        };
      });
      this.emit();
    };

    try {
      if (!isTauriEnv()) {
        const mockReply = imageDataUrl
          ? `[Mock ${modelId}] Image received (${Math.round(
              imageDataUrl.length / 1024
            )} KB). Background streaming works while switching threads.`
          : `[Mock ${modelId}] Concurrent response for "${trimmed}". You can switch to another chat thread while this streams.`;
        let acc = '';
        for (const ch of mockReply) {
          if (controller.signal.aborted) break;
          acc += ch;
          updateAssistant(acc);
          await new Promise((r) => setTimeout(r, 14));
        }
        if (controller.signal.aborted) {
          updateAssistant(acc, stoppedText);
        }
      } else {
        const apiMessages = buildApiMessages(
          { system_prompt: updatedThread.system_prompt, messages: historyForApi },
          supportsVision
        );

        const resp = await fetch(`${apiBaseUrl}/chat/completions`, {
          method: 'POST',
          headers: buildAuthHeaders(apiKey),
          body: JSON.stringify({
            model: modelId,
            messages: apiMessages,
            temperature: updatedThread.temperature ?? 0.7,
            max_tokens: updatedThread.max_tokens ?? 2048,
            stream: true,
          }),
          signal: controller.signal,
        });

        if (!resp.ok) {
          const errText = await resp.text();
          throw new Error(`HTTP ${resp.status}: ${errText}`);
        }

        const contentType = resp.headers.get('content-type') || '';
        if (contentType.includes('text/event-stream') && resp.body) {
          const reader = resp.body.getReader();
          const decoder = new TextDecoder();
          let buffer = '';
          let rawAccumulated = '';
          let reasoningAccumulated = '';

          const processSseLine = (line: string) => {
            const clean = line.trim();
            if (!clean.startsWith('data:')) return;
            const payload = clean.slice(5).trim();
            if (payload === '[DONE]') return;
            let parsed: {
              error?: { message?: unknown } | string;
              choices?: Array<{
                delta?: { content?: unknown; reasoning_content?: unknown };
                finish_reason?: unknown;
              }>;
            };
            try {
              parsed = JSON.parse(payload);
            } catch {
              // ignore SSE keepalives
              return;
            }
            if (parsed?.error || parsed?.choices?.[0]?.finish_reason === 'error') {
              const errObj = parsed?.error;
              const errMsg =
                typeof errObj === 'object' &&
                errObj !== null &&
                typeof errObj.message === 'string' &&
                errObj.message.trim()
                  ? errObj.message
                  : typeof errObj === 'string' && errObj.trim()
                    ? errObj
                    : 'Upstream streaming error';
              throw new Error(errMsg);
            }
            const rDelta = parsed?.choices?.[0]?.delta?.reasoning_content;
            const cDelta = parsed?.choices?.[0]?.delta?.content;
            let changed = false;
            if (typeof rDelta === 'string' && rDelta.length > 0) {
              reasoningAccumulated += rDelta;
              changed = true;
            }
            if (typeof cDelta === 'string' && cDelta.length > 0) {
              rawAccumulated += cDelta;
              changed = true;
            }
            if (changed) {
              const split = splitThinkingText(rawAccumulated, reasoningAccumulated);
              updateAssistant(split.content, null, split.reasoning);
            }
          };

          while (true) {
            const { done, value } = await reader.read();
            if (done) break;
            buffer += decoder.decode(value, { stream: true });
            const lines = buffer.split('\n');
            buffer = lines.pop() ?? '';

            for (const line of lines) {
              processSseLine(line);
            }
          }
          buffer += decoder.decode();
          if (buffer.trim()) {
            for (const line of buffer.split('\n')) {
              if (line.trim()) {
                processSseLine(line);
              }
            }
          }
          if (controller.signal.aborted) {
            const split = splitThinkingText(rawAccumulated, reasoningAccumulated);
            updateAssistant(split.content, stoppedText, split.reasoning);
          }
        } else {
          const data = await resp.json();
          const rawContent =
            data?.choices?.[0]?.message?.content ?? JSON.stringify(data);
          const rawReasoning =
            typeof data?.choices?.[0]?.message?.reasoning_content === 'string'
              ? data.choices[0].message.reasoning_content
              : '';
          const split = splitThinkingText(rawContent, rawReasoning);
          updateAssistant(split.content, null, split.reasoning);
        }
      }
    } catch (e) {
      if (controller.signal.aborted) {
        const existing = this.threads
          .find((t) => t.id === threadId)
          ?.messages.find((m) => m.id === assistantId);
        updateAssistant(
          existing?.content ?? '',
          stoppedText,
          existing?.reasoning ?? null
        );
      } else {
        const errMsg = formatError(e);
        updateAssistant(errMsg, errMsg);
      }
    } finally {
      if (this.controllers.get(threadId) === controller) {
        this.controllers.delete(threadId);
        this.streamingIds.delete(threadId);
      }
      const finalThread = this.deletedIds.has(threadId)
        ? undefined
        : this.threads.find((t) => t.id === threadId);
      if (finalThread) {
        try {
          await saveChat(finalThread);
        } catch {
          // ignore persistence error
        }
      }
      this.emit();
    }
  }
}

export const chatManager = new ChatManager();
