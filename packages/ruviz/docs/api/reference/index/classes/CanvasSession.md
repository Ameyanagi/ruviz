[**ruviz**](../../README.md)

***

[ruviz](../../README.md) / [index](../README.md) / CanvasSession

# Class: CanvasSession

Defined in: [index.ts:2124](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2124)

Main-thread interactive canvas session.

## Constructors

### Constructor

> **new CanvasSession**(`module`, `rawSession`, `canvas`): `CanvasSession`

Defined in: [index.ts:2138](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2138)

#### Parameters

##### module

`__module`

##### rawSession

`WebCanvasSession`

##### canvas

`HTMLCanvasElement`

#### Returns

`CanvasSession`

## Properties

### mode

> `readonly` **mode**: [`SessionMode`](../../shared/type-aliases/SessionMode.md) = `"main-thread"`

Defined in: [index.ts:2125](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2125)

## Methods

### \_pushCleanup()

> **\_pushCleanup**(`dispose`): `void`

Defined in: [index.ts:2345](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2345)

#### Parameters

##### dispose

() => `void`

#### Returns

`void`

***

### ~~destroy()~~

> **destroy**(): `void`

Defined in: [index.ts:2327](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2327)

#### Returns

`void`

#### Deprecated

Use detach() to clear the plot, or dispose() to remove bindings.

***

### detach()

> **detach**(): `void`

Defined in: [index.ts:2318](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2318)

Remove the plot but keep input/resize bindings for a later setPlot().

#### Returns

`void`

***

### dispose()

> **dispose**(): `void`

Defined in: [index.ts:2332](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2332)

Remove event/resize bindings and release the attached plot and worker.

#### Returns

`void`

***

### exportPng()

> **exportPng**(): `Promise`\<`Uint8Array`\<`ArrayBufferLike`\>\>

Defined in: [index.ts:2301](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2301)

#### Returns

`Promise`\<`Uint8Array`\<`ArrayBufferLike`\>\>

***

### exportSvg()

> **exportSvg**(): `Promise`\<`string`\>

Defined in: [index.ts:2309](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2309)

#### Returns

`Promise`\<`string`\>

***

### hasPlot()

> **hasPlot**(): `boolean`

Defined in: [index.ts:2147](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2147)

#### Returns

`boolean`

***

### hitAt()

> **hitAt**(`x`, `y`): [`SeriesHit`](../../shared/interfaces/SeriesHit.md) \| `null`

Defined in: [index.ts:2251](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2251)

The series data point under a canvas pixel, or `null`.

#### Parameters

##### x

`number`

##### y

`number`

#### Returns

[`SeriesHit`](../../shared/interfaces/SeriesHit.md) \| `null`

***

### legendEntryAt()

> **legendEntryAt**(`x`, `y`): `number` \| `null`

Defined in: [index.ts:2271](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2271)

The index of the series behind a legend entry at a canvas pixel, or `null`.

#### Parameters

##### x

`number`

##### y

`number`

#### Returns

`number` \| `null`

***

### pointerDown()

> **pointerDown**(`x`, `y`, `button`): `void`

Defined in: [index.ts:2220](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2220)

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

Defined in: [index.ts:2238](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2238)

#### Returns

`void`

***

### pointerMove()

> **pointerMove**(`x`, `y`): `void`

Defined in: [index.ts:2226](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2226)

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

Defined in: [index.ts:2232](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2232)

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

### render()

> **render**(): `void`

Defined in: [index.ts:2207](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2207)

#### Returns

`void`

***

### resetView()

> **resetView**(): `void`

Defined in: [index.ts:2214](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2214)

#### Returns

`void`

***

### resize()

> **resize**(`width?`, `height?`, `scaleFactor?`): `void`

Defined in: [index.ts:2185](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2185)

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

> **seriesCount**(): `number`

Defined in: [index.ts:2276](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2276)

#### Returns

`number`

***

### seriesLabel()

> **seriesLabel**(`seriesIndex`): `string` \| `null`

Defined in: [index.ts:2280](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2280)

#### Parameters

##### seriesIndex

`number`

#### Returns

`string` \| `null`

***

### seriesVisible()

> **seriesVisible**(`seriesIndex`): `boolean`

Defined in: [index.ts:2284](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2284)

#### Parameters

##### seriesIndex

`number`

#### Returns

`boolean`

***

### setBackendPreference()

> **setBackendPreference**(`backendPreference`): `void`

Defined in: [index.ts:2200](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2200)

#### Parameters

##### backendPreference

[`BackendPreference`](../../shared/type-aliases/BackendPreference.md)

#### Returns

`void`

***

### setPlot()

> **setPlot**(`plot`): `Promise`\<`void`\>

Defined in: [index.ts:2167](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2167)

#### Parameters

##### plot

[`PlotBuilder`](PlotBuilder.md)

#### Returns

`Promise`\<`void`\>

***

### setSeriesVisible()

> **setSeriesVisible**(`seriesIndex`, `visible`): `boolean`

Defined in: [index.ts:2293](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2293)

Show or hide a series and re-render; the legend entry stays, dimmed.
A grouped series toggles with its group. Returns `false` when the index
is out of range or no plot is attached.

#### Parameters

##### seriesIndex

`number`

##### visible

`boolean`

#### Returns

`boolean`

***

### setTime()

> **setTime**(`timeSeconds`): `void`

Defined in: [index.ts:2196](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2196)

#### Parameters

##### timeSeconds

`number`

#### Returns

`void`

***

### wheel()

> **wheel**(`deltaY`, `x`, `y`): `void`

Defined in: [index.ts:2244](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L2244)

#### Parameters

##### deltaY

`number`

##### x

`number`

##### y

`number`

#### Returns

`void`
