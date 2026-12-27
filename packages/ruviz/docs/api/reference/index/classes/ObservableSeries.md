[**ruviz**](../../README.md)

***

[ruviz](../../README.md) / [index](../README.md) / ObservableSeries

# Class: ObservableSeries

Defined in: [index.ts:887](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L887)

Mutable numeric data source for reactive plot updates.

## Constructors

### Constructor

> **new ObservableSeries**(`values`): `ObservableSeries`

Defined in: [index.ts:898](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L898)

#### Parameters

##### values

[`NumericArray`](../../shared/type-aliases/NumericArray.md)

#### Returns

`ObservableSeries`

## Accessors

### length

#### Get Signature

> **get** **length**(): `number`

Defined in: [index.ts:903](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L903)

##### Returns

`number`

## Methods

### \_toRawObservable()

> **\_toRawObservable**(`module?`): `Promise`\<`ObservableVecF64`\>

Defined in: [index.ts:932](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L932)

#### Parameters

##### module?

`__module`

#### Returns

`Promise`\<`ObservableVecF64`\>

***

### replace()

> **replace**(`values`): `void`

Defined in: [index.ts:907](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L907)

#### Parameters

##### values

[`NumericArray`](../../shared/type-aliases/NumericArray.md)

#### Returns

`void`

***

### setAt()

> **setAt**(`index`, `value`): `void`

Defined in: [index.ts:914](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L914)

#### Parameters

##### index

`number`

##### value

`number`

#### Returns

`void`

***

### snapshotValues()

> **snapshotValues**(): `number`[]

Defined in: [index.ts:928](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L928)

#### Returns

`number`[]

***

### values()

> **values**(): `Float64Array`

Defined in: [index.ts:924](https://github.com/Ameyanagi/ruviz/blob/main/packages/ruviz/src/index.ts#L924)

#### Returns

`Float64Array`
