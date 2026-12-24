//! The counts behind the histograms of `perf_hooks`.

use hdrhistogram::Histogram as Counts;
use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    function::This,
    Class, Constructor, Ctx, Object, Result,
};

use crate::{js::number::to_u64, js::throw_range_error};

pub(super) struct Histogram(Counts<u64>);

crate::js::js_state!('static Histogram);

type Receiver<'js> = This<Class<'js, Histogram>>;

fn read<T>(histogram: &Class<'_, Histogram>, read: impl FnOnce(&Histogram) -> T) -> Result<T> {
    Ok(read(&*histogram.try_borrow()?))
}

fn change<T>(histogram: &Class<'_, Histogram>, change: impl FnOnce(&mut Histogram) -> T) -> Result<T> {
    Ok(change(&mut *histogram.try_borrow_mut()?))
}

impl<'js> Trace<'js> for Histogram {
    fn trace<'a>(&self, _: Tracer<'a, 'js>) {}
}

impl<'js> JsClass<'js> for Histogram {
    const NAME: &'static str = "Histogram";
    type Mutable = Writable;

    fn constructor(ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Constructor::new_class::<Self, _, _>(ctx.clone(), |ctx: Ctx<'js>, lowest: f64, highest: f64, figures: u8| {
            let counts = Counts::new_with_bounds(to_u64(lowest), to_u64(highest), figures);
            Class::instance(ctx.clone(), Self(counts.map_err(|error| throw_range_error(&ctx, error))?))
        })
        .map(Some)
    }

    fn prototype(ctx: &Ctx<'js>) -> Result<Option<Object<'js>>> {
        let prototype = Object::new(ctx.clone())?;
        super::functions!(ctx, prototype;
            // Whether the value fits.
            "record" => |this: Receiver<'js>, value: f64| change(&this, |counts| counts.0.record(to_u64(value)).is_ok());
            "recordCorrected" => |this: Receiver<'js>, value: f64, interval: f64| {
                change(&this, |counts| counts.0.record_correct(to_u64(value), to_u64(interval)).is_ok())
            };
            "add" => |this: Receiver<'js>, other: Class<'js, Self>| -> Result<f64> {
                let other = read(&other, |other| other.0.clone())?;
                change(&this, |counts| counts.add(&other))
            };
            "subtract" => |ctx: Ctx<'js>, this: Receiver<'js>, other: Class<'js, Self>| -> Result<()> {
                let other = read(&other, |other| other.0.clone())?;
                change(&this, |counts| counts.0.subtract(&other))?.map_err(|error| throw_range_error(&ctx, error))
            };
            "reset" => |this: Receiver<'js>| change(&this, |counts| counts.0.reset());
            "count" => |this: Receiver<'js>| read(&this, |counts| counts.0.len() as f64);
            "min" => |this: Receiver<'js>| read(&this, |counts| counts.0.min() as f64);
            "max" => |this: Receiver<'js>| read(&this, |counts| counts.0.max() as f64);
            "moment" => |this: Receiver<'js>, order: i32| read(&this, |counts| counts.moment(order));
            "countAt" => |this: Receiver<'js>, value: f64| read(&this, |counts| counts.0.count_at(to_u64(value)) as f64);
            "fractionUpTo" => |this: Receiver<'js>, value: f64| {
                read(&this, |counts| counts.0.quantile_below(to_u64(value)))
            };
            "percentile" => |this: Receiver<'js>, percentile: f64| {
                read(&this, |counts| counts.0.value_at_percentile(percentile) as f64)
            };
            "percentiles" => |this: Receiver<'js>| read(&this, Self::percentiles);
        );
        Ok(Some(prototype))
    }
}

impl Histogram {
    /// Add the counts of another histogram. Returns how many values do not fit.
    fn add(&mut self, other: &Counts<u64>) -> f64 {
        let mut dropped = 0;
        for step in other.iter_recorded() {
            let count = step.count_at_value();
            if self.0.record_n(step.value_iterated_to(), count).is_err() {
                dropped += count;
            }
        }
        dropped as f64
    }

    /// The mean for order 1, and the central moments for the others.
    fn moment(&self, order: i32) -> f64 {
        let total = self.0.len() as f64;
        let average = |term: &dyn Fn(f64) -> f64| {
            let steps = self.0.iter_recorded();
            steps
                .map(|step| {
                    let value = self.0.median_equivalent(step.value_iterated_to()) as f64;
                    term(value) * step.count_at_value() as f64
                })
                .sum::<f64>()
                / total
        };
        let mean = average(&|value| value);
        if order == 1 {
            mean
        } else {
            average(&|value| (value - mean).powi(order))
        }
    }

    /// Percentiles that halve the distance to 100, each followed by its value.
    fn percentiles(&self) -> Vec<f64> {
        let steps = self.0.iter_quantiles(1);
        steps
            .flat_map(|step| {
                [step.quantile_iterated_to() * 100.0, self.0.lowest_equivalent(step.value_iterated_to()) as f64]
            })
            .collect()
    }
}
