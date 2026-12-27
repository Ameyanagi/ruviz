[**ruviz**](../../README.md)

***

[ruviz](../../README.md) / [index](../README.md) / PlotBuilder

# Class: PlotBuilder

Defined in: [index.ts:1050](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1050)

Fluent plot builder for static export and interactive canvas mounting.

## Constructors

### Constructor

> **new PlotBuilder**(`state?`): `PlotBuilder`

Defined in: [index.ts:1068](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1068)

#### Parameters

##### state?

`PlotState`

#### Returns

`PlotBuilder`

## Methods

### \_revision()

> **\_revision**(): `number`

Defined in: [index.ts:2023](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2023)

#### Returns

`number`

***

### \_toRawPlot()

> **\_toRawPlot**(`module?`): `Promise`\<`JsPlot`\>

Defined in: [index.ts:1962](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1962)

#### Parameters

##### module?

`__module`

#### Returns

`Promise`\<`JsPlot`\>

***

### addLine()

> **addLine**(`input`): `this`

Defined in: [index.ts:1684](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1684)

#### Parameters

##### input

`LineSeriesInput`

#### Returns

`this`

***

### addScatter()

> **addScatter**(`input`): `this`

Defined in: [index.ts:1692](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1692)

#### Parameters

##### input

`ScatterSeriesInput`

#### Returns

`this`

***

### annotateText()

> **annotateText**(`x`, `y`, `text`, `style?`): `this`

Defined in: [index.ts:1587](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1587)

Adds a text annotation at data coordinates — a reference-line label, a
peak marker. The default is 10pt black, so pass a `color` when the plot
uses a dark theme.

#### Parameters

##### x

`number`

##### y

`number`

##### text

`string`

##### style?

[`TextAnnotationStyle`](../../shared/interfaces/TextAnnotationStyle.md)

#### Returns

`this`

***

### bar()

> **bar**(`input`): `this`

Defined in: [index.ts:1696](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1696)

#### Parameters

##### input

`BarSeriesInput`

#### Returns

`this`

***

### boxplot()

> **boxplot**(`input`, `style?`): `this`

Defined in: [index.ts:1723](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1723)

#### Parameters

##### input

[`NumericArray`](../../shared/type-aliases/NumericArray.md) \| [`ObservableSeries`](ObservableSeries.md)

##### style?

[`BoxplotSeriesStyle`](../../shared/type-aliases/BoxplotSeriesStyle.md)

#### Returns

`this`

***

### clone()

> **clone**(): `PlotBuilder`

Defined in: [index.ts:1872](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1872)

#### Returns

`PlotBuilder`

***

### contour()

> **contour**(`input`): `this`

Defined in: [index.ts:1800](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1800)

#### Parameters

##### input

`ContourInput`

#### Returns

`this`

***

### dispose()

> **dispose**(): `void`

Defined in: [index.ts:1876](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1876)

#### Returns

`void`

***

### dpi()

> **dpi**(`dpi`): `this`

Defined in: [index.ts:1383](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1383)

Sets the output DPI, scaling the pixels exported from the figure size.

#### Parameters

##### dpi

`number`

#### Returns

`this`

***

### ecdf()

> **ecdf**(`input`, `style?`): `this`

Defined in: [index.ts:1790](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1790)

#### Parameters

##### input

[`NumericArray`](../../shared/type-aliases/NumericArray.md)

##### style?

[`StrokedSeriesStyle`](../../shared/type-aliases/StrokedSeriesStyle.md)

#### Returns

`this`

***

### errorBars()

> **errorBars**(`input`): `this`

Defined in: [index.ts:1737](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1737)

#### Parameters

##### input

`ErrorBarsInput`

#### Returns

`this`

***

### errorBarsXY()

> **errorBarsXY**(`input`): `this`

Defined in: [index.ts:1755](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1755)

#### Parameters

##### input

`ErrorBarsXYInput`

#### Returns

`this`

***

### figure()

> **figure**(`options`): `this`

Defined in: [index.ts:1245](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1245)

Applies figure-level presentation settings in one call.

These are chosen as a set — a journal's column width, body point size and
rule weight are one decision — so they are grouped rather than spread over
individual chained setters. Omitted fields keep their current value.

The call is atomic: every option is validated before any is applied, so a
rejected value leaves the plot unchanged.

```ts
plot.figure({ size: [3.25, 2.5], dpi: 300, fontSize: 9, fontFamily: "serif" });
```

#### Parameters

##### options

[`FigureOptions`](../../shared/interfaces/FigureOptions.md)

#### Returns

`this`

***

### grid()

> **grid**(`enabled?`): `this`

Defined in: [index.ts:1459](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1459)

#### Parameters

##### enabled?

`boolean` = `true`

#### Returns

`this`

***

### heatmap()

> **heatmap**(`input`): `this`

Defined in: [index.ts:1730](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1730)

#### Parameters

##### input

readonly [`NumericArray`](../../shared/type-aliases/NumericArray.md)[]

#### Returns

`this`

***

### histogram()

> **histogram**(`input`, `style?`): `this`

Defined in: [index.ts:1712](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1712)

#### Parameters

##### input

[`NumericArray`](../../shared/type-aliases/NumericArray.md) \| [`ObservableSeries`](ObservableSeries.md)

##### style?

[`HistogramSeriesStyle`](../../shared/type-aliases/HistogramSeriesStyle.md)

#### Returns

`this`

***

### hline()

> **hline**(`y`, `style?`): `this`

Defined in: [index.ts:1572](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1572)

Adds a horizontal reference line spanning the plot width at data
y-coordinate `y`. Without a style it renders as the core default, a 1pt
dashed gray.

#### Parameters

##### y

`number`

##### style?

[`ReferenceLineStyle`](../../shared/interfaces/ReferenceLineStyle.md)

#### Returns

`this`

***

### invertX()

> **invertX**(): `this`

Defined in: [index.ts:1490](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1490)

Flip the x axis after its range resolves, so it runs high-to-low.

#### Returns

`this`

***

### invertY()

> **invertY**(): `this`

Defined in: [index.ts:1502](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1502)

Flip the y axis after its range resolves.

On a horizontal categorical chart this puts the first category at the
top, so ranked bars read in the order they were given.

#### Returns

`this`

***

### kde()

> **kde**(`input`, `style?`): `this`

Defined in: [index.ts:1780](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1780)

#### Parameters

##### input

[`NumericArray`](../../shared/type-aliases/NumericArray.md)

##### style?

[`KdeSeriesStyle`](../../shared/type-aliases/KdeSeriesStyle.md)

#### Returns

`this`

***

### legend()

> **legend**(`position?`): `this`

Defined in: [index.ts:1448](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1448)

#### Parameters

##### position?

`"best"` \| `"upper_right"` \| `"upper_left"` \| `"lower_left"` \| `"lower_right"` \| `"right"` \| `"center_left"` \| `"center_right"` \| `"lower_center"` \| `"upper_center"` \| `"center"` \| `"outside_right"` \| `"outside_left"` \| `"outside_upper"` \| `"outside_lower"` = `"best"`

#### Returns

`this`

***

### line()

> **line**(`input`): `this`

Defined in: [index.ts:1680](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1680)

#### Parameters

##### input

`LineSeriesInput`

#### Returns

`this`

***

### mount()

> **mount**(`canvas`, `options?`): `Promise`\<[`CanvasSession`](CanvasSession.md)\>

Defined in: [index.ts:1937](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1937)

#### Parameters

##### canvas

`HTMLCanvasElement`

##### options?

[`CanvasSessionOptions`](../../shared/interfaces/CanvasSessionOptions.md)

#### Returns

`Promise`\<[`CanvasSession`](CanvasSession.md)\>

***

### mountWorker()

> **mountWorker**(`canvas`, `options?`): `Promise`\<[`WorkerSession`](WorkerSession.md)\>

Defined in: [index.ts:1948](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1948)

#### Parameters

##### canvas

`HTMLCanvasElement`

##### options?

[`WorkerSessionOptions`](../../shared/interfaces/WorkerSessionOptions.md)

#### Returns

`Promise`\<[`WorkerSession`](WorkerSession.md)\>

***

### pie()

> **pie**(`values`, `labelsInput?`): `this`

Defined in: [index.ts:1812](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1812)

#### Parameters

##### values

[`NumericArray`](../../shared/type-aliases/NumericArray.md)

##### labelsInput?

readonly `string`[] \| `ArrayLike`\<`string`\>

#### Returns

`this`

***

### polarLine()

> **polarLine**(`input`): `this`

Defined in: [index.ts:1856](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1856)

#### Parameters

##### input

`PolarLineInput`

#### Returns

`this`

***

### radar()

> **radar**(`input`): `this`

Defined in: [index.ts:1823](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1823)

#### Parameters

##### input

`RadarInput`

#### Returns

`this`

***

### renderPng()

> **renderPng**(): `Promise`\<`Uint8Array`\<`ArrayBufferLike`\>\>

Defined in: [index.ts:1894](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1894)

#### Returns

`Promise`\<`Uint8Array`\<`ArrayBufferLike`\>\>

***

### renderSvg()

> **renderSvg**(): `Promise`\<`string`\>

Defined in: [index.ts:1909](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1909)

#### Returns

`Promise`\<`string`\>

***

### save()

> **save**(`options?`): `Promise`\<`void`\>

Defined in: [index.ts:1923](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1923)

#### Parameters

##### options?

[`PlotSaveOptions`](../../shared/interfaces/PlotSaveOptions.md)

#### Returns

`Promise`\<`void`\>

***

### scatter()

> **scatter**(`input`): `this`

Defined in: [index.ts:1688](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1688)

#### Parameters

##### input

`ScatterSeriesInput`

#### Returns

`this`

***

### setDpi()

> **setDpi**(`dpi`): `this`

Defined in: [index.ts:1387](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1387)

#### Parameters

##### dpi

`number`

#### Returns

`this`

***

### setGrid()

> **setGrid**(`enabled?`): `this`

Defined in: [index.ts:1463](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1463)

#### Parameters

##### enabled?

`boolean` = `true`

#### Returns

`this`

***

### setLegend()

> **setLegend**(`position?`): `this`

Defined in: [index.ts:1452](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1452)

#### Parameters

##### position?

`"best"` \| `"upper_right"` \| `"upper_left"` \| `"lower_left"` \| `"lower_right"` \| `"right"` \| `"center_left"` \| `"center_right"` \| `"lower_center"` \| `"upper_center"` \| `"center"` \| `"outside_right"` \| `"outside_left"` \| `"outside_upper"` \| `"outside_lower"` = `"best"`

#### Returns

`this`

***

### setSizePx()

> **setSizePx**(`width`, `height`): `this`

Defined in: [index.ts:1225](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1225)

#### Parameters

##### width

`number`

##### height

`number`

#### Returns

`this`

***

### setTheme()

> **setTheme**(`theme`): `this`

Defined in: [index.ts:1401](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1401)

#### Parameters

##### theme

`"light"` \| `"dark"` \| `"seaborn"` \| `"publication"` \| `"minimal"` \| `"presentation"`

#### Returns

`this`

***

### setTicks()

> **setTicks**(`enabled`): `this`

Defined in: [index.ts:1412](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1412)

#### Parameters

##### enabled

`boolean`

#### Returns

`this`

***

### setTitle()

> **setTitle**(`title`): `this`

Defined in: [index.ts:1422](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1422)

#### Parameters

##### title

`string`

#### Returns

`this`

***

### setXLabel()

> **setXLabel**(`label`): `this`

Defined in: [index.ts:1432](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1432)

#### Parameters

##### label

`string`

#### Returns

`this`

***

### setXLim()

> **setXLim**(`minimum`, `maximum`): `this`

Defined in: [index.ts:1473](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1473)

#### Parameters

##### minimum

`number`

##### maximum

`number`

#### Returns

`this`

***

### setXScale()

> **setXScale**(`scale`, `linthresh?`): `this`

Defined in: [index.ts:1512](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1512)

#### Parameters

##### scale

`"linear"` \| `"log"` \| `"symlog"`

##### linthresh?

`number`

#### Returns

`this`

***

### setYLabel()

> **setYLabel**(`label`): `this`

Defined in: [index.ts:1442](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1442)

#### Parameters

##### label

`string`

#### Returns

`this`

***

### setYLim()

> **setYLim**(`minimum`, `maximum`): `this`

Defined in: [index.ts:1483](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1483)

#### Parameters

##### minimum

`number`

##### maximum

`number`

#### Returns

`this`

***

### setYScale()

> **setYScale**(`scale`, `linthresh?`): `this`

Defined in: [index.ts:1522](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1522)

#### Parameters

##### scale

`"linear"` \| `"log"` \| `"symlog"`

##### linthresh?

`number`

#### Returns

`this`

***

### sizePx()

> **sizePx**(`width`, `height`): `this`

Defined in: [index.ts:1221](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1221)

#### Parameters

##### width

`number`

##### height

`number`

#### Returns

`this`

***

### theme()

> **theme**(`theme`): `this`

Defined in: [index.ts:1397](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1397)

#### Parameters

##### theme

`"light"` \| `"dark"` \| `"seaborn"` \| `"publication"` \| `"minimal"` \| `"presentation"`

#### Returns

`this`

***

### ticks()

> **ticks**(`enabled`): `this`

Defined in: [index.ts:1408](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1408)

#### Parameters

##### enabled

`boolean`

#### Returns

`this`

***

### title()

> **title**(`title`): `this`

Defined in: [index.ts:1418](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1418)

#### Parameters

##### title

`string`

#### Returns

`this`

***

### toSnapshot()

> **toSnapshot**(): [`PlotSnapshot`](../../shared/interfaces/PlotSnapshot.md)

Defined in: [index.ts:1884](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1884)

#### Returns

[`PlotSnapshot`](../../shared/interfaces/PlotSnapshot.md)

***

### violin()

> **violin**(`input`, `style?`): `this`

Defined in: [index.ts:1846](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1846)

#### Parameters

##### input

[`NumericArray`](../../shared/type-aliases/NumericArray.md)

##### style?

[`StrokedSeriesStyle`](../../shared/type-aliases/StrokedSeriesStyle.md)

#### Returns

`this`

***

### vline()

> **vline**(`x`, `style?`): `this`

Defined in: [index.ts:1557](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1557)

Adds a vertical reference line spanning the plot height at data
x-coordinate `x` — an absorption edge, a threshold, a boundary. Without a
style it renders as the core default, a 1pt dashed gray.

#### Parameters

##### x

`number`

##### style?

[`ReferenceLineStyle`](../../shared/interfaces/ReferenceLineStyle.md)

#### Returns

`this`

***

### xlabel()

> **xlabel**(`label`): `this`

Defined in: [index.ts:1428](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1428)

#### Parameters

##### label

`string`

#### Returns

`this`

***

### xlim()

> **xlim**(`minimum`, `maximum`): `this`

Defined in: [index.ts:1469](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1469)

#### Parameters

##### minimum

`number`

##### maximum

`number`

#### Returns

`this`

***

### xscale()

> **xscale**(`scale`, `linthresh?`): `this`

Defined in: [index.ts:1508](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1508)

#### Parameters

##### scale

`"linear"` \| `"log"` \| `"symlog"`

##### linthresh?

`number`

#### Returns

`this`

***

### ylabel()

> **ylabel**(`label`): `this`

Defined in: [index.ts:1438](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1438)

#### Parameters

##### label

`string`

#### Returns

`this`

***

### ylim()

> **ylim**(`minimum`, `maximum`): `this`

Defined in: [index.ts:1479](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1479)

#### Parameters

##### minimum

`number`

##### maximum

`number`

#### Returns

`this`

***

### yscale()

> **yscale**(`scale`, `linthresh?`): `this`

Defined in: [index.ts:1518](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1518)

#### Parameters

##### scale

`"linear"` \| `"log"` \| `"symlog"`

##### linthresh?

`number`

#### Returns

`this`

***

### fromSnapshot()

> `static` **fromSnapshot**(`snapshot`): `PlotBuilder`

Defined in: [index.ts:1081](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L1081)

#### Parameters

##### snapshot

[`PlotSnapshot`](../../shared/interfaces/PlotSnapshot.md)

#### Returns

`PlotBuilder`
