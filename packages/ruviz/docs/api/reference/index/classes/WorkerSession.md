[**ruviz**](../../README.md)

***

[ruviz](../../README.md) / [index](../README.md) / WorkerSession

# Class: WorkerSession

Defined in: [index.ts:2351](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2351)

Worker-backed interactive canvas session with main-thread fallback support.

## Constructors

### Constructor

> **new WorkerSession**(`canvas`, `mode`, `fallbackSession?`): `WorkerSession`

Defined in: [index.ts:2372](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2372)

#### Parameters

##### canvas

`HTMLCanvasElement`

##### mode

[`SessionMode`](../../shared/type-aliases/SessionMode.md)

##### fallbackSession?

[`CanvasSession`](CanvasSession.md)

#### Returns

`WorkerSession`

## Properties

### mode

> `readonly` **mode**: [`SessionMode`](../../shared/type-aliases/SessionMode.md)

Defined in: [index.ts:2352](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2352)

## Accessors

### canvas

#### Get Signature

> **get** **canvas**(): `HTMLCanvasElement`

Defined in: [index.ts:2395](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2395)

##### Returns

`HTMLCanvasElement`

## Methods

### \_pushCleanup()

> **\_pushCleanup**(`dispose`): `void`

Defined in: [index.ts:2793](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2793)

#### Parameters

##### dispose

() => `void`

#### Returns

`void`

***

### attachWorker()

> **attachWorker**(`worker`): `void`

Defined in: [index.ts:2404](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2404)

#### Parameters

##### worker

`Worker`

#### Returns

`void`

***

### ~~destroy()~~

> **destroy**(): `void`

Defined in: [index.ts:2756](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2756)

#### Returns

`void`

#### Deprecated

Use detach() to clear the plot, or dispose() to remove bindings.

***

### detach()

> **detach**(): `void`

Defined in: [index.ts:2739](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2739)

Remove the plot but keep input/resize bindings for a later setPlot().

#### Returns

`void`

***

### dispose()

> **dispose**(): `void`

Defined in: [index.ts:2761](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2761)

Remove event/resize bindings and release the attached plot and worker.

#### Returns

`void`

***

### exportPng()

> **exportPng**(): `Promise`\<`Uint8Array`\<`ArrayBufferLike`\>\>

Defined in: [index.ts:2708](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2708)

#### Returns

`Promise`\<`Uint8Array`\<`ArrayBufferLike`\>\>

***

### exportSvg()

> **exportSvg**(): `Promise`\<`string`\>

Defined in: [index.ts:2721](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2721)

#### Returns

`Promise`\<`string`\>

***

### hasPlot()

> **hasPlot**(): `boolean`

Defined in: [index.ts:2417](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2417)

#### Returns

`boolean`

***

### hitAt()

> **hitAt**(`x`, `y`): `Promise`\<[`SeriesHit`](../../shared/interfaces/SeriesHit.md) \| `null`\>

Defined in: [index.ts:2624](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2624)

The series data point under a canvas pixel, or `null`. Asynchronous
because a worker session answers from the worker; the main-thread
fallback resolves immediately.

#### Parameters

##### x

`number`

##### y

`number`

#### Returns

`Promise`\<[`SeriesHit`](../../shared/interfaces/SeriesHit.md) \| `null`\>

***

### legendEntryAt()

> **legendEntryAt**(`x`, `y`): `Promise`\<`number` \| `null`\>

Defined in: [index.ts:2638](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2638)

The index of the series behind a legend entry at a canvas pixel, or `null`.

#### Parameters

##### x

`number`

##### y

`number`

#### Returns

`Promise`\<`number` \| `null`\>

***

### pointerDown()

> **pointerDown**(`x`, `y`, `button`): `void`

Defined in: [index.ts:2554](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2554)

#### Parameters

##### x

`number`

##### y

`number`

##### button

`number`

#### Returns

`void`

***

### pointerLeave()

> **pointerLeave**(): `void`

Defined in: [index.ts:2593](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2593)

#### Returns

`void`

***

### pointerMove()

> **pointerMove**(`x`, `y`): `void`

Defined in: [index.ts:2567](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2567)

#### Parameters

##### x

`number`

##### y

`number`

#### Returns

`void`

***

### pointerUp()

> **pointerUp**(`x`, `y`, `button`): `void`

Defined in: [index.ts:2580](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2580)

#### Parameters

##### x

`number`

##### y

`number`

##### button

`number`

#### Returns

`void`

***

### ready()

> **ready**(): `Promise`\<`void`\>

Defined in: [index.ts:2734](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2734)

#### Returns

`Promise`\<`void`\>

***

### render()

> **render**(): `void`

Defined in: [index.ts:2505](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2505)

#### Returns

`void`

***

### resetView()

> **resetView**(): `void`

Defined in: [index.ts:2541](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2541)

#### Returns

`void`

***

### resize()

> **resize**(`width?`, `height?`, `scaleFactor?`): `void`

Defined in: [index.ts:2465](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2465)

#### Parameters

##### width?

`number`

##### height?

`number`

##### scaleFactor?

`number`

#### Returns

`void`

***

### seriesCount()

> **seriesCount**(): `Promise`\<`number`\>

Defined in: [index.ts:2651](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2651)

#### Returns

`Promise`\<`number`\>

***

### seriesLabel()

> **seriesLabel**(`seriesIndex`): `Promise`\<`string` \| `null`\>

Defined in: [index.ts:2664](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2664)

#### Parameters

##### seriesIndex

`number`

#### Returns

`Promise`\<`string` \| `null`\>

***

### seriesVisible()

> **seriesVisible**(`seriesIndex`): `Promise`\<`boolean`\>

Defined in: [index.ts:2677](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2677)

#### Parameters

##### seriesIndex

`number`

#### Returns

`Promise`\<`boolean`\>

***

### setBackendPreference()

> **setBackendPreference**(`backendPreference`): `void`

Defined in: [index.ts:2494](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2494)

#### Parameters

##### backendPreference

[`BackendPreference`](../../shared/type-aliases/BackendPreference.md)

#### Returns

`void`

***

### setPlot()

> **setPlot**(`plot`): `Promise`\<`void`\>

Defined in: [index.ts:2425](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2425)

#### Parameters

##### plot

[`PlotBuilder`](PlotBuilder.md)

#### Returns

`Promise`\<`void`\>

***

### setSeriesVisible()

> **setSeriesVisible**(`seriesIndex`, `visible`): `Promise`\<`boolean`\>

Defined in: [index.ts:2695](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2695)

Show or hide a series and re-render; the legend entry stays, dimmed.
A grouped series toggles with its group. Resolves `false` when the
index is out of range or no plot is attached.

#### Parameters

##### seriesIndex

`number`

##### visible

`boolean`

#### Returns

`Promise`\<`boolean`\>

***

### setTime()

> **setTime**(`timeSeconds`): `void`

Defined in: [index.ts:2481](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2481)

#### Parameters

##### timeSeconds

`number`

#### Returns

`void`

***

### wheel()

> **wheel**(`deltaY`, `x`, `y`): `void`

Defined in: [index.ts:2606](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2606)

#### Parameters

##### deltaY

`number`

##### x

`number`

##### y

`number`

#### Returns

`void`
