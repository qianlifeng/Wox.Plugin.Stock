const { positionBadges } = require("../presentation")
const { StockPlugin } = require("../stock")
const { normalizeWatchlist, addWatchItem, removeWatchItem } = require("../instruments")
const { quotesWithFallback, TtlCache } = require("../providers")

const ctx = {}
const instrument = { market: "hk", code: "00700", name: "Tencent", quoteId: "116.00700" }

test("watchlist normalizes codes and avoids duplicates", () => {
  const list = normalizeWatchlist(JSON.stringify([{ market: "hk", code: "700", name: "Tencent" }]))
  expect(list[0].code).toBe("00700")
  expect(addWatchItem(list, instrument).reason).toBe("exists")
})

test("watchlist edits retain decimal position fields through settings reloads and membership changes", () => {
  const other = { market: "us", code: "AAPL", name: "Apple" }
  const saved = normalizeWatchlist(JSON.stringify([{ ...instrument, avgCost: 0, shares: "0.25" }]))
  const added = addWatchItem(saved, other).list
  const restored = normalizeWatchlist(JSON.stringify(removeWatchItem(added, other).list))
  expect(restored).toEqual([{ ...instrument, avgCost: "0", shares: "0.25" }])
})

test("edit and clear a watched position, update profit on refresh, and restore the quote subtitle", async () => {
  const stock = new StockPlugin()
  stock.api = { SaveSetting: jest.fn(), UpdateResult: jest.fn(), Notify: jest.fn() }
  stock.watchlist = [instrument]
  const query = async () => (await stock.query(ctx, { Search: "" })).Results[0]
  const formOf = row => row.Actions.find(action => action.Type === "form")
  const edit = formOf(await query())
  expect(edit.Form.map(field => field.Value.Key)).toEqual(["avgCost", "shares"])
  await edit.OnSubmit(ctx, { Values: { avgCost: "80", shares: "2.5" } })
  const saved = JSON.parse(stock.api.SaveSetting.mock.calls[0][2])
  expect(normalizeWatchlist(saved)[0]).toMatchObject({ avgCost: "80", shares: "2.5" })
  const latest = () => stock.api.UpdateResult.mock.calls.at(-1)[1]
  expect(latest().Tails.map(tail => tail.Tooltip)).toEqual(["2.5@HK$80"])
  expect(formOf(latest()).Id).toBe(edit.Id)
  for (const [price, pnl, fill] of [[100, "+HK$50.00 (+25.00%)", "#027A48"], [76, "-HK$10.00 (-5.00%)", "#B42318"], [80, "HK$0.00 (0.00%)", stock.tailColor]]) {
    stock.watchlistQuotes.set(instrument.quoteId, { providerId: "tencent", price, currency: "HKD" })
    await stock.publishVisibleQuotes()
    expect(latest().Tails[0].Tooltip).toBe("2.5@HK$80")
    expect(latest().Tails[1].Tooltip).toBe(pnl)
    expect(latest().Tails[1].Image.ImageData).toContain(`fill="${fill}"`)
  }
  expect(formOf(latest()).Form.map(field => field.Value.DefaultValue)).toEqual(["80", "2.5"])
  await edit.OnSubmit(ctx, { Values: { avgCost: "text", shares: "-1" } })
  expect(stock.api.SaveSetting).toHaveBeenCalledTimes(1)
  await edit.OnSubmit(ctx, { Values: { avgCost: "0", shares: ".25" } })
  expect(latest().Tails.slice(0, 2).map(tail => tail.Tooltip)).toEqual([".25@HK$0", "+HK$20.00"])
  await edit.OnSubmit(ctx, { Values: { avgCost: "", shares: "" } })
  expect(latest().SubTitle).toBe("00700 · Hong Kong · Tencent")
  expect(latest().Tails.map(tail => tail.Tooltip)).toEqual(["80.00"])
  expect(stock.watchlist).toHaveLength(1)
})

test("positions use compact currency notation and group large profits", () => {
  expect(positionBadges({ market: "us", shares: "613", avgCost: "197.24" }, { price: 400 }).map(badge => badge.text)).toEqual(["613@$197.24", "+$124,291.88 (+102.80%)"])
  expect(positionBadges({ market: "a", avgCost: "8.15" }, null).map(badge => badge.text)).toEqual(["—@¥8.15", ""])
  expect(positionBadges({ market: "us", shares: "12" }, { price: 6 }).map(badge => badge.text)).toEqual(["12@—", ""])
})

test("watchlist sorts by numeric position P/L or return with unheld stocks last in both directions", async () => {
  const stock = new StockPlugin()
  const data = [
    ["UNHELD", "", "", 200], ["LOSS", "2", "100", 80], ["OFFLINE", "1", "50", null],
    ["VOLUME", "100", "100", 110], ["FLAT", "1", "100", 100], ["RATE", "1", "20", 40],
    ["FREE", "2", "0", 10], ["SOLD", "0", "10", 15]
  ]
  stock.watchlist = data.map(([code, shares, avgCost]) => ({ market: "us", code, name: code, quoteId: code, shares, avgCost }))
  for (const [code, , , price] of data) {
    if (price !== null) stock.watchlistQuotes.set(code, { providerId: "yahoo", price })
  }
  const expected = {
    profit_desc: ["VOLUME", "RATE", "FREE", "FLAT", "LOSS", "OFFLINE"],
    profit_asc: ["LOSS", "FLAT", "RATE", "FREE", "VOLUME", "OFFLINE"],
    return_desc: ["RATE", "VOLUME", "FLAT", "LOSS", "OFFLINE", "FREE"],
    return_asc: ["LOSS", "FLAT", "VOLUME", "RATE", "OFFLINE", "FREE"]
  }
  for (const [sort, titles] of Object.entries(expected)) {
    const { Results, Refinements } = await stock.query(ctx, { Search: "", Refinements: { sort } })
    expect(Results.map(row => row.Title)).toEqual([...titles, "UNHELD", "SOLD"])
    expect(Refinements[0]).toMatchObject({ Id: "sort", Type: "singleSelect" })
    expect(Refinements[0].Options.map(option => option.Value)).toContain(sort)
  }
  stock.api = { RefreshQuery: jest.fn(), UpdateResult: jest.fn() }
  await stock.publishVisibleQuotes()
  expect(stock.api.RefreshQuery).not.toHaveBeenCalled()
  stock.watchlistQuotes.set("OFFLINE", { providerId: "yahoo", price: 5 })
  await stock.publishVisibleQuotes()
  expect(stock.api.RefreshQuery).toHaveBeenCalledTimes(1)
  stock.search = jest.fn().mockResolvedValue({ instruments: stock.watchlist })
  stock.quotes = jest.fn().mockResolvedValue(stock.watchlist.map(item => stock.cachedWatchlistQuote(item)))
  const search = await stock.query(ctx, { Search: "test", Refinements: { sort: "return_asc" } })
  expect(search.Results.map(row => row.Title)).toEqual(data.map(([code]) => code))
  expect(search.Refinements[0].Options.map(option => option.Value)).toEqual(["default", "desc", "asc"])
})

test("quotes fall back and cache by provider and symbol", async () => {
  const failing = { markets: ["hk"], symbolFor: () => "first", quotes: jest.fn().mockRejectedValue(new Error("offline")) }
  const fallback = { markets: ["hk"], symbolFor: () => "second", pageUrl: () => "https://example.com", quotes: jest.fn().mockResolvedValue([{ symbol: "second", price: 100 }]) }
  const options = { providers: { failing, fallback }, order: { hk: ["failing", "fallback"] }, cache: new TtlCache(60000), now: 1000 }
  expect((await quotesWithFallback([instrument], options))[0]).toMatchObject({ price: 100, providerId: "fallback" })
  expect((await quotesWithFallback([instrument], options))[0].price).toBe(100)
  expect(fallback.quotes).toHaveBeenCalledTimes(1)
})

test("SDK query, watchlist actions, and MRU restore preserve identity", async () => {
  const stock = new StockPlugin()
  const api = {
    GetSetting: jest.fn().mockResolvedValue("[]"),
    SaveSetting: jest.fn().mockResolvedValue(undefined),
    OnMRURestore: jest.fn().mockResolvedValue(undefined),
    RegisterPluginTool: jest.fn().mockResolvedValue({}),
    Notify: jest.fn().mockResolvedValue(undefined)
  }
  await stock.init(ctx, { API: api })
  expect(api.RegisterPluginTool).toHaveBeenCalledTimes(5)
  expect((await stock.query(ctx, { Search: "" })).Results[0].Title).toBe("i18n:empty_watchlist_title")
  stock.search = jest.fn().mockResolvedValue({ instruments: [instrument] })
  stock.quotes = jest.fn().mockResolvedValue([{ providerId: "tencent", price: 100, change: 2, changePercent: 2, time: 0 }])
  const result = (await stock.query(ctx, { Search: "700" })).Results[0]
  expect(result.IdentityKey).toBe("stock:hk:00700")
  expect(result.Tails[0].Tooltip).toBe("100.00")
  const add = result.Actions.find((action) => action.Name === "i18n:action_add")
  await add.Action(ctx)
  expect(JSON.parse(api.SaveSetting.mock.calls[0][2])[0].code).toBe("00700")
  const restored = await stock.restoreResult(ctx, { ContextData: add.ContextData })
  expect(restored.IdentityKey).toBe(result.IdentityKey)
  expect(restored.Actions.find(action => action.Name === "i18n:action_remove")).toBeDefined()
  expect(restored.Actions[0].Id).not.toBe(add.Id)
  stock.stopWatchlistRefresh()
})

test("quote badge widths follow the longest value in each result column", async () => {
  const stock = new StockPlugin()
  stock.tailColor = "#123456"
  const secondInstrument = { ...instrument, code: "00001", quoteId: "116.00001" }
  const firstQuote = { providerId: "tencent", price: 100, change: 2, changePercent: 2, time: 0 }
  const secondQuote = { ...firstQuote, price: 12345.67, change: -1, changePercent: -17.26, extended: { session: "pre", change: 1, changePercent: 7.15 } }
  stock.search = jest.fn().mockResolvedValue({ instruments: [instrument, secondInstrument] })
  stock.quotes = jest.fn().mockResolvedValue([firstQuote, secondQuote])
  stock.api = { UpdateResult: jest.fn().mockResolvedValue(true) }
  const rows = (await stock.query(ctx, { Search: "test" })).Results
  const widths = rows[0].Tails.map(tail => tail.ImageWidth)
  expect(rows[1].Tails.map(tail => tail.ImageWidth)).toEqual(widths)
  expect(widths[0]).toBeGreaterThan(50)
  expect(widths[1]).toBeGreaterThan(40)
  expect(widths[2]).toBe(89)
  expect(rows[0].Tails.map(tail => tail.Tooltip)).toEqual(["100.00", "+2.00%", ""])
  expect(rows[1].Tails.map(tail => tail.Tooltip)).toEqual(["12345.67", "-17.26%", "Pre +7.15%"])
  expect(rows[0].Tails[0].Image.ImageData).toContain('#123456')
  expect(rows[0].Tails[0].Image.ImageData).toContain('>100.00</text>')
  expect(rows[0].Tails[2].Image.ImageData).not.toContain('<rect')
  expect(rows[1].Tails[2].Image.ImageData).toContain('translate(5 5)')
  expect(rows[1].Tails[2].Image.ImageData).toContain('&#8203;     Pre +7.15%</text>')

  stock.watchlist = [instrument]
  stock.watchlistQuotes.set(instrument.quoteId, { ...firstQuote, price: 123456789.12 })
  await stock.publishVisibleQuotes()
  const updates = stock.api.UpdateResult.mock.calls.map(call => call[1])
  expect(updates).toHaveLength(2)
  expect(updates[0].Tails[0].ImageWidth).toBeGreaterThan(widths[0])
  expect(updates[1].Tails[0].ImageWidth).toBe(updates[0].Tails[0].ImageWidth)
})

test("only held stocks get the leading badges and every visible column keeps its width", async () => {
  const stock = new StockPlugin()
  const instruments = ["TSLA", "AMD", "AAPL"].map(code => ({ market: "us", code, name: code }))
  stock.watchlist = [{ ...instruments[0], shares: "613", avgCost: "197.24" }, { ...instruments[1], shares: "2", avgCost: "100" }, instruments[2]]
  const quotes = instruments.map(() => ({ providerId: "yahoo", price: 400, change: 2, changePercent: 1 }))
  quotes[2].extended = { session: "post", change: 1, changePercent: 0.5 }
  stock.search = jest.fn().mockResolvedValue({ instruments })
  stock.quotes = jest.fn().mockResolvedValue(quotes)
  stock.api = { UpdateResult: jest.fn() }
  const { Results: rows } = await stock.query(ctx, { Search: "test" })
  const widths = row => row.Tails.map(tail => tail.ImageWidth)
  expect(rows[0].Tails.map(tail => tail.Tooltip)).toEqual(["613@$197.24", "+$124,291.88 (+102.80%)", "400.00", "+1.00%", ""])
  expect(rows[0].SubTitle).not.toContain("@")
  expect(widths(rows[1])).toEqual(widths(rows[0]))
  expect(widths(rows[2])).toEqual(widths(rows[0]).slice(2))
  expect(rows[2].Tails.map(tail => tail.Tooltip)).toEqual(["400.00", "+1.00%", "Post +0.50%"])
  stock.watchlist[1].shares = "123456789"
  await stock.publishVisibleQuotes()
  const updates = stock.api.UpdateResult.mock.calls.map(call => call[1])
  expect(widths(updates[1])).toEqual(widths(updates[0]))
  expect(widths(updates[0])[0]).toBeGreaterThan(widths(rows[0])[0])
  expect(widths(updates[0])[1]).toBeGreaterThan(widths(rows[0])[1])
  expect(widths(updates[2])).toEqual(widths(updates[0]).slice(2))
})

test("unused badge columns take no space and labels remain unscaled", async () => {
  const stock = new StockPlugin()
  stock.search = jest.fn().mockResolvedValue({ instruments: [instrument] })
  stock.quotes = jest.fn().mockResolvedValue([{ providerId: "tencent", price: 2, change: 0, changePercent: null }])
  const result = (await stock.query(ctx, { Search: "test" })).Results[0]
  expect(result.Tails).toHaveLength(1)
  expect(result.Tails[0].ImageWidth).toBeLessThan(50)
  expect(result.Tails[0].Image.ImageData).toContain('font-size="11"')
})

test("failed setting writes leave the watchlist unchanged", async () => {
  const stock = new StockPlugin()
  stock.api = { SaveSetting: jest.fn().mockRejectedValue(new Error("failed")) }
  expect(await stock.persistWatchlist(ctx, [instrument])).toBe(false)
  expect(stock.watchlist).toEqual([])
})
test("original plugin identity and saved watchlist are retained", async () => {
  const manifest = require("../../plugin.json")
  expect(manifest.Id).toBe("074ff6c9-50d1-4c26-9583-c6e48b3c48f2")
  expect(manifest.SettingDefinitions[0].Value.Key).toBe("watchlist")
  const stock = new StockPlugin()
  stock.refreshWatchlist = jest.fn().mockResolvedValue(undefined)
  const api = { GetSetting: jest.fn().mockResolvedValue(JSON.stringify([instrument])) }
  await stock.init(ctx, { API: api })
  expect(api.GetSetting).toHaveBeenCalledWith(ctx, "watchlist")
  expect((await stock.query(ctx, { Search: "" })).Results[0].IdentityKey).toBe("stock:hk:00700")
  stock.stopWatchlistRefresh()
})

test("registered stock tools invoke shared search and watchlist operations", async () => {
  const stock = new StockPlugin()
  const registered = new Map()
  const api = {
    GetSetting: jest.fn().mockResolvedValue("[]"),
    SaveSetting: jest.fn().mockResolvedValue(undefined),
    RegisterPluginTool: jest.fn(async (_ctx, registration) => { registered.set(registration.Tool.Name, registration.Handler); return {} })
  }
  await stock.init(ctx, { API: api })
  stock.search = jest.fn().mockResolvedValue({ providerId: "eastmoney", instruments: [instrument] })
  expect((await registered.get("search_stocks")(ctx, { Arguments: { text: "700", market: "hk" } })).Output.instruments).toEqual([instrument])
  expect((await registered.get("add_watchlist")(ctx, { Arguments: instrument })).Output.added).toBe(true)
  expect((await registered.get("list_watchlist")(ctx, { Arguments: {} })).Output.instruments).toHaveLength(1)
  expect((await registered.get("remove_watchlist")(ctx, { Arguments: instrument })).Output.removed).toBe(true)
  stock.stopWatchlistRefresh()
})
