# Example: VA

```d2
camera -> grabber

grabber -> classifier
grabber -> recorder

classifier -> car_processor
classifier -> person_processor

car_processor -> recorder
car_processor -> logger

person_processor -> recorder
person_processor -> logger

logger -> stdout

```