const { randomUUID } = require("crypto")
const { PERIODS, getHistory } = require("./history")
const { primaryHotkey, priceSymbol, quoteIcon } = require("./presentation")
const { sameInstrument } = require("./instruments")
const { currencyForMarket } = require("./providers")
const { saveLogo } = require("./logo")

const labels = {
  en_US: { price: "Price", cost: "Cost", error: "History unavailable. Select a period to retry.", missing: "Quote unavailable" },
  zh_CN: { price: "价格", cost: "成本", error: "走势暂不可用，请选择周期重试。", missing: "暂无报价" }
}
const DEFAULT_PERIOD = "year"

function validPeriod(value) {
  return typeof value === "string" && Object.hasOwn(PERIODS, value)
}

function periodRefinement(defaultPeriod) {
  return {
    Id: "period", Type: "singleSelect", Title: "i18n:chart_period", Hotkey: primaryHotkey("t"),
    DefaultValue: [validPeriod(defaultPeriod) ? defaultPeriod : DEFAULT_PERIOD], Persist: false,
    Options: Object.keys(PERIODS).map(Value => ({ Value, Title: PERIODS[Value].label }))
  }
}

function text(value, style = {}) { return { type: "text", props: { text: String(value), style } } }
function row(children, style = {}) { return { type: "row", props: { style }, children } }
function column(children, style = {}) { return { type: "column", props: { style }, children } }
function number(value, signed = false) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "—"
  return `${signed && value > 0 ? "+" : ""}${value.toFixed(2)}`
}
function dateLabel(time, timezone, period) {
  const options = period === "intraday" ? { hour: "2-digit", minute: "2-digit", hourCycle: "h23" } : period === "week" ? { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23" } : { year: "numeric", month: "2-digit", day: "2-digit" }
  try { return new Intl.DateTimeFormat("en-GB", { ...options, timeZone: timezone }).format(new Date(time * 1000)) }
  catch { return new Intl.DateTimeFormat("en-GB", { ...options, timeZone: "UTC" }).format(new Date(time * 1000)) }
}

const yAxisWidth = 100
const gridLines = 8
const tickHeight = 16

function priceAxis(low, high, suffix) {
  const ticks = low === high ? [high] : Array.from({ length: gridLines }, (_, i) => high - (high - low) * (i / (gridLines - 1)))
  const labels = ticks.map(price => row([
    text(number(price) + suffix, { fontSize: 12, lineHeight: tickHeight, maxLines: 1, color: "$textSecondary" })
  ], { justifyContent: "end" }))
  return column(labels, { width: yAxisWidth, padding: { vertical: 2 }, alignItems: "stretch", justifyContent: ticks.length === 1 ? "center" : "space-between" })
}

// The native chart scales to its samples. Give it the proportional portion of the
// combined price/cost range so tooltip values and trading dates stay intact.
function costPlot(plot, low, high, cost) {
  let bandLow = low, bandHigh = high
  if (low === high && cost !== low) {
    const padding = Math.min(low / 2, Math.abs(cost - low) / 8)
    bandLow -= padding
    bandHigh += padding
  }
  const axisLow = Math.min(bandLow, cost), axisHigh = Math.max(bandHigh, cost)
  const span = axisHigh - axisLow
  const layer = { left: 2, right: 2, top: 2, bottom: 2, alignItems: "stretch" }
  const spacer = flex => ({ type: "spacer", props: { style: { flex } } })
  const series = []
  if (axisHigh > bandHigh) series.push(spacer((axisHigh - bandHigh) / span))
  plot.props.style.flex = span ? (bandHigh - bandLow) / span : 1
  plot.props.chart.showGrid = false
  plot.props.chart.plotPadding = 0
  series.push(plot)
  if (bandLow > axisLow) series.push(spacer((bandLow - axisLow) / span))

  const costFraction = span ? (axisHigh - cost) / span : 0.5
  const marker = []
  if (costFraction > 0) marker.push(spacer(costFraction))
  const dashes = Array.from({ length: 24 }, () => row([], { flex: 1, height: 2, backgroundColor: "$warning" }))
  marker.push(row(dashes, { gap: 3 }))
  if (costFraction < 1) marker.push(spacer(1 - costFraction))
  const grid = Array.from({ length: gridLines }, () => row([], { height: 1, backgroundColor: "$border" }))
  const view = { type: "stack", props: { style: { flex: 1 } }, children: [
    column(grid, { ...layer, justifyContent: "space-between" }),
    column(series, layer),
    column(marker, layer)
  ] }
  return { view, low: axisLow, high: axisHigh }
}

function timeAxis(labels, costLegend) {
  const last = labels.length - 1
  const ticks = last < 1 ? [[0, "center"]] : [[0, "start"], [last, "end"]]
  if (last > 1) ticks.splice(1, 0, [Math.round(last / 2), "center"])
  const cells = ticks.map(([index, justifyContent]) => row([
    text(labels[index], { fontSize: 12, color: "$textSecondary", maxLines: 1 })
  ], { flex: 1, justifyContent, overflow: "hidden" }))
  if (!costLegend) return row(cells, { gap: 4, padding: { left: 2, right: yAxisWidth + 2 } })
  return row([
    row(cells, { flex: 1, gap: 4, padding: { horizontal: 2 } }),
    row([text(costLegend, { color: "$warning", fontSize: 12, maxLines: 1 })], { width: yAxisWidth, justifyContent: "end" })
  ])
}

function tree(instrument, quote, state, t) {
  const color = quote?.change > 0 ? "$success" : quote?.change < 0 ? "$error" : "$text"
  const icon = quoteIcon(quote?.change || 0)
  const image = state.logo || { imageType: icon.ImageType, imageData: icon.ImageData }
  const tabs = { type: "tabs", key: "period", props: { value: state.period, items: Object.keys(PERIODS).map(value => ({ value, label: PERIODS[value].label })), style: { flex: 1 }, onChange: { $handler: "period" } } }
  const identity = row([
    { type: "image", props: { source: image, style: { width: 42, height: 42 } } },
    column([
      text(quote?.name || instrument.name, { fontSize: 20, fontWeight: "semibold", maxLines: 2 }),
      text(`${instrument.code} · ${instrument.market.toUpperCase()}`, { color: "$textSecondary", fontSize: 12 })
    ], { flex: 1, gap: 5 })
  ], { flex: 1, gap: 10, alignItems: "center" })
  const periodControl = row([tabs], { width: 220, padding: 2, borderColor: "$border", borderWidth: 1, borderRadius: 9 })
  const price = column([
    text(quote ? `${number(quote.price)} ${quote.currency || ""}` : t.missing, { fontSize: 22, fontWeight: "semibold" }),
    text(quote ? `${number(quote.change, true)} (${number(quote.changePercent, true)}%)` : "", { color, fontSize: 13 })
  ], { gap: 4, alignItems: "end" })
  const header = row([
    identity,
    row([periodControl], { flex: 1, justifyContent: "center" }),
    row([price], { flex: 1, justifyContent: "end" })
  ], { gap: 8, alignItems: "center" })
  let chart
  if (state.loading || state.error || !state.history) {
    chart = column([row([state.loading ? { type: "loading", props: { style: { width: 32, height: 32 } } } : text(t.error, { color: "$textSecondary" })], { justifyContent: "center" })], { flex: 1, justifyContent: "center", alignItems: "stretch" })
  } else {
    const { points, timezone } = state.history
    const pointLabels = points.map(point => dateLabel(point.time, timezone, state.period))
    const values = points.map(point => point.price)
    const suffix = quote?.currency ? ` ${quote.currency}` : ""
    const plot = { type: "line-chart", key: "chart", props: {
      label: t.price, values, pointLabels,
      style: { flex: 1, color },
      chart: { showGrid: true, gridLines, showXAxis: false, yAxis: "none", fill: true, tooltipPosition: "floating", valueSuffix: suffix }
    } }
    const low = Math.min(...values), high = Math.max(...values)
    const cost = state.avgCost
    const pricePlot = cost ? costPlot(plot, low, high, Number(cost)) : { view: plot, low, high }
    const currency = quote?.currency || currencyForMarket(instrument.market)
    const costLegend = cost ? `${t.cost} ${priceSymbol(currency)}${cost}` : ""
    chart = column([
      row([
        column([pricePlot.view], { flex: 1, padding: { vertical: tickHeight / 2 }, alignItems: "stretch" }),
        priceAxis(pricePlot.low, pricePlot.high, suffix)
      ], { flex: 1, alignItems: "stretch" }),
      timeAxis(pointLabels, costLegend)
    ], { flex: 1, gap: 2, alignItems: "stretch" })
  }
  const content = column([header, chart], { padding: 20, gap: 18, alignItems: "stretch" })
  return { version: 1, root: content }
}

function createDetail(plugin, instrument, quote, returnQuery, language, detailQuery, period = DEFAULT_PERIOD) {
  const t = labels[language] || labels.en_US
  const document = randomUUID()
  const id = `detail:${instrument.market}:${instrument.code}:${document}`
  const key = `${instrument.market}:${instrument.code}`
  const cacheKey = `history:${key}:${period}`
  const history = plugin.cache?.get(cacheKey, plugin.now())
  const holding = plugin.watchlist?.find(item => sameInstrument(item, instrument))
  const state = { period, avgCost: holding?.avgCost, history, loading: !history, error: false, generation: 0, logo: plugin.logoCache?.get(key) }
  const preview = () => ({ PreviewType: "woxview", PreviewData: JSON.stringify(tree(instrument, quote, state, t)), WoxViewID: document, OnWoxViewEvent: onEvent })
  async function publish(eventCtx) { await plugin.api.UpdateResult(eventCtx, { Id: id, Preview: preview() }) }
  let visible = false, visibility = 0
  async function loadChart(eventCtx, showLoading) {
    const generation = ++state.generation
    state.loading = true
    state.error = false
    state.history = null
    if (showLoading) await publish(eventCtx)
    if (!visible || generation !== state.generation) return
    try {
      const history = await getHistory(instrument, period, plugin.fetchImpl)
      if (!visible || generation !== state.generation) return
      plugin.cache?.set(cacheKey, history, plugin.now())
      state.history = history
    } catch {
      if (!visible || generation !== state.generation) return
      state.error = true
    }
    state.loading = false
    await publish(eventCtx)
  }
  async function loadHeader(eventCtx, currentVisibility) {
    const logo = async () => {
      if (!plugin.fetchLogo) return null
      if (plugin.logoCache?.has(key)) return plugin.logoCache.get(key)
      try {
        const value = await plugin.fetchLogo(instrument)
        if (value) {
          plugin.logoCache?.set(key, value)
          await saveLogo(plugin.cacheFolder, instrument, value)
        }
        return value
      } catch { return null }
    }
    const getQuote = async () => {
      if (quote || !plugin.quotes) return quote
      try { return (await plugin.quotes([instrument]))[0] || null } catch { return null }
    }
    const [newLogo, newQuote] = await Promise.all([logo(), getQuote()])
    if (!visible || currentVisibility !== visibility) return
    state.logo = newLogo
    quote = newQuote
    await publish(eventCtx)
  }
  async function onEvent(eventCtx, event) {
    if (event.Type === "hide") {
      visible = false
      visibility++
      state.generation++
      return
    }
    if (event.Type === "show") {
      if (visible) return
      visible = true
      const currentVisibility = ++visibility
      await Promise.all([
        loadHeader(eventCtx, currentVisibility),
        state.loading ? loadChart(eventCtx, false) : Promise.resolve()
      ])
      return
    }
    const nextPeriod = event.Args?.[0]
    if (!visible || event.Type || event.Handler !== "period" || !validPeriod(nextPeriod)) return
    if (nextPeriod === period) {
      if (state.error) await loadChart(eventCtx, true)
      return
    }
    // ChangeQuery starts with fresh refinements. Seed the clicked tab as its initial selection.
    await plugin.api.ChangeQuery(eventCtx, {
      QueryType: "input", QueryText: detailQuery,
      ContextData: { stockQuery: detailQuery, stockDetail: JSON.stringify(instrument), stockReturnQuery: returnQuery, stockPeriod: nextPeriod }
    })
  }
  return { Id: id, Title: quote?.name || instrument.name, Icon: quoteIcon(quote?.change || 0), Preview: preview(), Actions: [{
    Name: `i18n:action_back`, IsDefault: true, PreventHideAfterAction: true,
    Action: async (eventCtx) => {
      visible = false
      visibility++
      state.generation++
      await plugin.api.ChangeQuery(eventCtx, { QueryType: "input", QueryText: returnQuery })
    }
  }] }
}

module.exports = { createDetail, tree, periodRefinement, validPeriod }
