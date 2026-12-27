[**ruviz**](../../README.md)

***

[ruviz](../../README.md) / [index](../README.md) / SineSignal

# Class: SineSignal

Defined in: [index.ts:944](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L944)

Procedural sine-wave signal for temporal playback in interactive sessions.

## Constructors

### Constructor

> **new SineSignal**(`options`): `SineSignal`

Defined in: [index.ts:948](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L948)

#### Parameters

##### options

[`SineSignalOptions`](../../shared/interfaces/SineSignalOptions.md)

#### Returns

`SineSignal`

## Properties

### options

> `readonly` **options**: [`NormalizedSineSignalOptions`](../../shared/interfaces/NormalizedSineSignalOptions.md)

Defined in: [index.ts:945](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L945)

## Accessors

### length

#### Get Signature

> **get** **length**(): `number`

Defined in: [index.ts:953](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L953)

##### Returns

`number`

## Methods

### \_toRawSignal()

> **\_toRawSignal**(`module?`): `Promise`\<`SignalVecF64`\>

Defined in: [index.ts:981](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L981)

#### Parameters

##### module?

`__module`

#### Returns

`Promise`\<`SignalVecF64`\>

***

### valuesAt()

> **valuesAt**(`timeSeconds`): `Float64Array`

Defined in: [index.ts:957](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L957)

#### Parameters

##### timeSeconds

`number`

#### Returns

`Float64Array`
