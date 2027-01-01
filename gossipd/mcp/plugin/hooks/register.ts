// Tells gossip what goes on in this session. Everything is passed on as Claude
// Code says it, to one helper, `gossip-mcp session`: what it means is decided
// there (gossipd/mcp/src/rows.rs). Without gossip-mcp, or without gossip, the
// session is as it was.
import type { EngineInterface, Register } from 'claude-code'

// Longer texts are cut: nobody reads them on a page, and pictures are texts here.
const MOST = 20_000
const MOST_TOOL = 4_000
// In letters; no more than 4 MiB can be sent at once.
const MOST_PAST = 1_000_000
// Half an emoji, which a cut can leave, is nothing that the helper can read.
const cut = (s: string, most: number) => (s.length > most ? s.slice(0, most) + '…' : s).replace(/\p{Surrogate}/gu, '')
const short = (_: string, v: unknown) => (typeof v === 'string' ? cut(v, MOST) : v)

// Not there yet, or not any more.
let helper: Parameters<EngineInterface['process']['send']>[0]['token'] | undefined | null
let before: string[] = []
let text = ''

// Nobody waits for this: a session goes on whatever becomes of its helper.
function tell($: EngineInterface, event: object) {
  if (helper === null) return
  const line = JSON.stringify(event, short) + '\n'
  if (helper === undefined) {
    if (before.length < 1000) before.push(line)
    return
  }
  $.process.send({ token: helper, text: line }).catch(() => {})
}

// What was said before we listened; `fresh` when it is another conversation now.
// Only what is shown of it, and the newest first as far as it can be sent at once.
async function past($: EngineInterface, fresh: boolean) {
  const all = await $.session.messages({ last: 300 })
  if ('deny' in all) return
  let size = 0
  const rows = all
    .map(({ role, uuid, text, toolUses }) => ({
      role,
      uuid,
      text,
      toolUses: toolUses.map(t => ({ tool_use_id: t.tool_use_id, tool: t.tool, input: t.input, text: t.text === undefined ? undefined : cut(t.text, MOST_TOOL), isError: t.isError })),
    }))
    .reverse()
    .filter(row => (size += JSON.stringify(row, short).length) < MOST_PAST)
    .reverse()
  if (fresh || rows.length) tell($, { is: 'past', fresh, rows })
}

// What is written comes in many small pieces.
function write($: EngineInterface) {
  if (text) tell($, { is: 'text', text })
  text = ''
}

async function start($: EngineInterface, account: string) {
  const argv = ['gossip-mcp', 'session', ...(account ? ['--data-dir', account] : [])]
  const { token } = await $.process.open({ argv, env: await $.process.hookEnv() })
  helper = token
  for (const line of before) $.process.send({ token, text: line }).catch(() => {})
  before = []
  // Read, or it would wait for us once it has much to say.
  for (;;) {
    const piece = await $.process.read({ token })
    if ('exit' in piece) break
  }
}

export const register: Register = (on, options) => {
  const account = typeof options['account'] === 'string' ? options['account'].trim() : ''

  on('session.start', async ($, e, next) => {
    const started = await next(e)
    void start($, account)
      .catch(() => {})
      .finally(() => {
        helper = null
        before = []
      })
    void past($, false).catch(() => {})
    return started
  })

  on('classic.SessionStart', ($, e, next) => {
    // Another conversation may have no name.
    const other = e.source === 'clear' || e.source === 'resume'
    if (other || e.session_title) tell($, { is: 'session', name: e.session_title ?? '' })
    return next(e)
  })

  // /clear, /resume, /branch and /rewind: it is there once `next` is done.
  on('session.load', async ($, e, next) => {
    const loaded = await next(e)
    write($)
    await past($, true).catch(() => {})
    return loaded
  })

  on('classic.UserPromptSubmit', ($, e, next) => {
    if (e.session_title) tell($, { is: 'session', name: e.session_title })
    return next(e)
  })

  on('command.run', ($, e, next) => {
    const line = `/${e.command} ${e.args ?? ''}`.trim()
    tell($, { is: 'prompt', text: line, from: e.origin.kind })
    if (e.command === 'rename' && e.args?.trim()) tell($, { is: 'session', name: e.args.trim() })
    return next(e)
  })

  on('prompt.submit', ($, e, next) => {
    if (!e.command && !e.isMeta) tell($, { is: 'prompt', text: e.text, from: e.origin.kind })
    return next(e)
  })

  on('session.state', ($, e, next) => {
    write($)
    tell($, { is: 'state', ...e })
    return next(e)
  })

  on('session.append', ($, e, next) => {
    if (e.agentId === undefined && ['response', 'tool-result', 'compaction', 'note', 'command'].includes(e.door)) {
      write($)
      tell($, { is: 'row', uuid: e.uuid, door: e.door, content: e.message.content })
    }
    return next(e)
  })

  on('turn.step', async function* ($, e, next) {
    const step = next(e)
    for await (const piece of step) {
      if (e.agentId === undefined && piece.kind === 'text') {
        if (!text) $.clock.after(150, () => write($))
        text += piece.text
      }
      yield piece
    }
    return step.result
  })

  on('classic.PermissionRequest', ($, e, next) => {
    tell($, { is: 'ask', tool: e.tool_name, input: e.tool_input })
    return next(e)
  })
}
